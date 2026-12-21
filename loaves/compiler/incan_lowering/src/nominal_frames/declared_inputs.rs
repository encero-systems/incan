//! Checked statement and call operands that contribute native declaration demands.

use std::collections::BTreeMap;

use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee, Place, Statement, StatementKind};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{CollectionCallKind, FrameStorageFacts};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::frame_runtime::FrameRuntimeCall;
use crate::frame_typed_runtime::TypedRuntimeCall;
use crate::json_builtins::JsonOperand;

use super::{DeclaredFrameInput, frame_walk, future_result_type, native_call, whole_slot};

/// Visit static snapshots, operand preparation and reached statement effects in evaluation order.
pub(super) fn visit_statement_storage<'a>(
    body: &Body,
    statement: &'a Statement,
    site: Option<frame_walk::ReachedStatement<'_>>,
    statics: Option<&[incan_semantics_core::body_ir::StaticDeclaration]>,
    visit: &mut impl FnMut(DeclaredFrameInput<'a>, usize),
) {
    let start = statement.span.start;
    // A yielded text literal becomes the generator's owned element through its own allocation.
    if let StatementKind::Yield {
        value: incan_semantics_core::body_ir::Operand::Constant(incan_semantics_core::body_ir::Constant::Str(_)),
    } = &statement.kind
    {
        visit(
            DeclaredFrameInput::Runtime(FrameRuntimeCall::CloneTextSlice.path()),
            start,
        );
    }
    if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
        && let StatementKind::Race { destination, arms } = &statement.kind
        && let Ok(race) = crate::frame_races::RaceSelection::checked(destination.as_ref(), arms)
    {
        let arms = [race.arms[0].arm, race.arms[1].arm];
        visit(
            DeclaredFrameInput::Race(race.into_facts(start, position, branches), arms),
            start,
        );
    }
    let guarded_match = if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
        && let Some(statics) = statics
    {
        crate::frame_static_collections::checked_match(statement, statics, position, branches)
    } else {
        None
    };
    if site.is_some() {
        if crate::decimal_plan::uses_decimal_literal(statement) {
            visit(
                DeclaredFrameInput::Runtime(FrameRuntimeCall::DecimalFromParts.path()),
                start,
            );
        }
        if let Some(path) = crate::patterns::match_text_use(statement) {
            visit(DeclaredFrameInput::Runtime(path), start);
        }
        crate::frame_rust_items::visit_rust_items(&statement.kind, |path| {
            visit(DeclaredFrameInput::RustItem(path), start);
        });
        crate::frame_format_uses::visit_format_uses(body, statement, |format| {
            use crate::frame_format_uses::FormatInput;
            match format {
                FormatInput::Text(position) => visit(DeclaredFrameInput::FormatText(position), start),
                FormatInput::Value(input, format) => visit(DeclaredFrameInput::Format(input, format), start),
            }
        });
    }
    // An unscoped evaluator's statements have no site of their own: the lifted evaluator claims its copies from the
    // owner's declarations, so the owner declares them with its own.
    crate::frame_clone_uses::visit_owned_clones(body, statement, guarded_match.is_some(), |clone| {
        visit(DeclaredFrameInput::OwnedClone(clone), start);
    });
    if let Some(guarded_match) = guarded_match {
        visit(DeclaredFrameInput::StaticCollectionRead(guarded_match, None), start);
    }
    if let incan_semantics_core::body_ir::StatementKind::Assign {
        rvalue: incan_semantics_core::body_ir::Rvalue::Closure { body, .. },
        ..
    } = &statement.kind
        && crate::function_items::is_named_callable(body)
    {
        for path in crate::callable_values::callable_registration_paths() {
            visit(DeclaredFrameInput::Runtime(path), start);
        }
    }
    if let Some(statics) = statics {
        crate::frame_static_access::visit_checked_accesses(statement, statics, |access, input| {
            visit(
                DeclaredFrameInput::StaticAccess(access, input.filter(|_| site.is_some())),
                start,
            );
        });
        if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site {
            crate::frame_static_access::visit_scalar_accesses(statement, statics, position, branches, |read, input| {
                visit(DeclaredFrameInput::StaticCollectionRead(read, input), start);
            });
            if let Some(read) =
                crate::frame_static_collections::checked_static_comparison(statement, position, branches)
                    .or_else(|| {
                        crate::frame_static_collections::checked_hashed_write(statement, statics, position, branches)
                    })
                    .or_else(|| {
                        crate::frame_static_collections::checked_list_write(statement, statics, position, branches)
                    })
            {
                visit(DeclaredFrameInput::StaticCollectionRead(read, None), start);
            }
            crate::frame_static_collections::visit_value_reads(body, statement, statics, position, branches, |read| {
                visit(DeclaredFrameInput::StaticCollectionRead(read, None), start);
            });
        }
    }
}

/// Visit checked collection constructions and projected reads against this frame's cursor storage.
pub(super) fn visit_collection_inputs<'a>(
    body: &Body,
    statement: &'a Statement,
    site: Option<frame_walk::ReachedStatement<'_>>,
    storage: &FrameStorageFacts,
    cursors: &mut BTreeMap<usize, &'a incan_semantics_core::body_ir::PlaceOperand>,
    cached: &impl Fn(usize) -> bool,
    visit: &mut impl FnMut(DeclaredFrameInput<'a>, usize),
) {
    let start = statement.span.start;
    if let Some(site) = site
        && let Some(member) =
            crate::frame_generator_members::checked_member(body, statement, site.position, site.branches)
    {
        visit(DeclaredFrameInput::Collection(member), start);
    }
    if let Some(zip) = crate::frame_generator_members::checked_zip(body, statement) {
        visit(DeclaredFrameInput::Collection(zip), start);
    }
    if let Some(method) = crate::frame_collection_methods::checked_collection_method(body, statement) {
        visit(DeclaredFrameInput::Collection(method), start);
    }
    if let Some(read) = crate::frame_carrier_methods::checked_carrier_read(statement) {
        visit(DeclaredFrameInput::Collection(read), start);
    }
    if let Some(write) = crate::frame_carrier_writes::checked_carrier_write(statement) {
        visit(DeclaredFrameInput::Collection(write), start);
    }
    if let Some(comparison) = crate::frame_comparisons::checked_comparison(body, statement) {
        visit(DeclaredFrameInput::Collection(comparison), start);
    }
    if let Some(builtin) = crate::frame_sequence_builtins::checked_sequence_builtin(statement)
        .or_else(|| crate::frame_sequence_builtins::checked_enumeration(statement))
        .or_else(|| crate::frame_sequence_builtins::checked_list_generator(statement))
    {
        visit(DeclaredFrameInput::Collection(builtin), start);
    }
    visit_numeric_inputs(body, statement, visit);
    if let Some(comparison) = crate::frame_comparisons::checked_indexed_comparison(statement) {
        visit(DeclaredFrameInput::Collection(comparison), start);
    } else {
        crate::frame_indexed_fields::visit_materialized_operands(statement, |value| {
            visit(DeclaredFrameInput::Collection(value), start);
        });
    }
    if let Some(value) = crate::frame_indexed_fields::checked_indexed_value(body, statement, &storage.polls) {
        visit(DeclaredFrameInput::Collection(value), start);
    }
    if let Some(write) = crate::frame_indexed_fields::checked_indexed_assignment(statement) {
        visit(DeclaredFrameInput::Collection(write), start);
    }
    if let Some(alias) = crate::frame_projected_aliases::checked_index_alias(body, statement) {
        use internal_models_native::namespace_nominal_records::CheckedSequenceRead;
        if matches!(&alias.kind, CollectionCallKind::Read { fields, operation: CheckedSequenceRead::BorrowElement { mutable: false, .. } } if fields.is_empty())
            && body
                .locals
                .get(alias.local)
                .is_some_and(|local| crate::frame_sequence_reads::scalar_list_type(&local.ty))
        {
            visit(
                DeclaredFrameInput::IndexedValue(alias, OperationInput::WrittenArgument(0)),
                start,
            );
        } else {
            visit(DeclaredFrameInput::Collection(alias), start);
        }
    } else {
        crate::frame_sequence_reads::visit_sequence_reads(body, statement, |input| {
            let DeclaredFrameInput::Collection(read) = input else {
                visit(input, start);
                return;
            };
            if cached(read.local)
                && let CollectionCallKind::Read { fields, operation } = &read.kind
                && fields.is_empty()
                && let Some(runtime) = crate::frame_text_reads::TextRead::from_sequence_read(*operation)
            {
                visit(
                    DeclaredFrameInput::TypedRuntime(runtime.cached_path(), read.local),
                    start,
                );
            } else {
                visit(DeclaredFrameInput::Collection(read), start);
            }
        });
    }
    let typed_literal = crate::frame_literal_spreads::checked_typed_literal(body, statement);
    let has_typed_literal = typed_literal.is_some();
    if let Some(call) = typed_literal.or_else(|| crate::frame_collection_uses::checked_hash_literal(statement)) {
        visit(DeclaredFrameInput::Collection(call), start);
    }
    let named_return_source = site.and_then(|site| site.named_return_source);
    if let Some(input) = crate::frame_source_operands::checked_projected_return(body, statement, named_return_source) {
        visit(DeclaredFrameInput::Collection(input), start);
    }
    crate::frame_source_operands::visit_tuple_inputs(body, statement, |input| {
        visit(DeclaredFrameInput::Collection(input), start);
    });
    if let Some(constructor) = crate::frame_source_operands::checked_constructor_inputs(body, statement)
        .or_else(|| crate::frame_source_operands::checked_variant_inputs(statement))
    {
        visit(DeclaredFrameInput::SelectedCall(constructor), start);
    }
    if !has_typed_literal
        && let Some(list) = crate::frame_collection_uses::checked_collection_call(
            body,
            statement,
            &storage.taking,
            &storage.polls,
            cursors,
        )
    {
        visit(DeclaredFrameInput::Collection(list), start);
    }
}

/// Visit a statement's checked arithmetic helper and the float validation that keeps a stored `f32` value finite.
fn visit_numeric_inputs<'a>(body: &Body, statement: &Statement, visit: &mut impl FnMut(DeclaredFrameInput<'a>, usize)) {
    let start = statement.span.start;
    let validates = match crate::frame_typed_runtime::checked_arithmetic(body, statement) {
        Some((path, local, finite)) => {
            visit(DeclaredFrameInput::TypedRuntime(path, local), start);
            finite
        }
        None => crate::frame_typed_runtime::stores_exact_float(body, statement),
    };
    if validates {
        visit(
            DeclaredFrameInput::Runtime(FrameRuntimeCall::ValidateFloat.path()),
            start,
        );
    }
}

/// Visit the checked call's guarded effects before the selected call ABI and argument preparation.
pub(super) fn visit_call_inputs<'a>(
    body: &'a Body,
    (callee, args, destination): (&'a Callee, &'a [ArgumentElement], Option<&'a Place>),
    start: usize,
    site: Option<frame_walk::ReachedStatement<'_>>,
    statics: Option<&[incan_semantics_core::body_ir::StaticDeclaration]>,
    generator: &std::cell::OnceCell<bool>,
    declarations: &impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    cached: &impl Fn(usize) -> bool,
    visit: &mut impl FnMut(DeclaredFrameInput<'a>, usize),
) {
    if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
        && let Some(method) =
            crate::frame_static_methods::checked_static_method(callee, args, start, position, branches)
    {
        for clone in args
            .iter()
            .skip(1)
            .filter_map(|argument| crate::frame_clone_uses::guarded_argument_clone(body, argument, start))
        {
            visit(DeclaredFrameInput::OwnedClone(clone), start);
        }
        visit(DeclaredFrameInput::StaticMethod(method), start);
    }
    if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
        && let Some(statics) = statics
        && let Some(read) =
            crate::frame_static_collections::checked_read(callee, args, destination, statics, start, position, branches)
    {
        visit(DeclaredFrameInput::StaticCollectionRead(read, None), start);
    }
    if let Some(join) = crate::sequence_builtins::TextJoinInput::for_checked_call(body, callee, args, || {
        *generator.get_or_init(|| body.is_generator())
    }) {
        if let Some(value) = args.first().and_then(ArgumentElement::as_one) {
            crate::runtime_calls::visit_text_borrow_facade(body, value, &mut |path| {
                visit(DeclaredFrameInput::Runtime(path), start);
            });
        }
        visit(DeclaredFrameInput::Runtime(join.path()), start);
    }
    if crate::call_arguments::local_call_owns_literal_text(declarations, callee, args) {
        visit(
            DeclaredFrameInput::Runtime(crate::frame_runtime::FrameRuntimeCall::CloneTextSlice.path()),
            start,
        );
    }
    if let Some((kind, local, literals)) = TypedRuntimeCall::checked(callee, args, destination) {
        for _ in 0..literals {
            visit(
                DeclaredFrameInput::Runtime(FrameRuntimeCall::CloneTextSlice.path()),
                start,
            );
        }
        visit(DeclaredFrameInput::TypedRuntime(kind.path(), local), start);
    }
    for (kind, local) in TypedRuntimeCall::checked_bridge(callee, args) {
        visit(DeclaredFrameInput::TypedRuntime(kind.path(), local), start);
    }
    for path in crate::bytes_plan::span_literal_runtime(callee, args) {
        visit(DeclaredFrameInput::Runtime(path), start);
    }
    if let Some((json, value)) = JsonOperand::checked(callee, args) {
        crate::runtime_calls::visit_text_borrow_facade(body, value, &mut |path| {
            visit(DeclaredFrameInput::Runtime(path), start);
        });
        let input = match json {
            JsonOperand::Stored(local) => DeclaredFrameInput::JsonWriter(crate::json_builtins::JSON_TEXT, Some(local)),
            JsonOperand::Literal(path) => DeclaredFrameInput::JsonWriter(path, None),
        };
        visit(input, start);
    }
    if let Some(call) = crate::frame_resize::checked_resize(body, callee, args, destination, start)
        .or_else(|| crate::frame_sequence_builtins::checked_sequence_call(body, callee, args, destination, start))
    {
        visit(DeclaredFrameInput::SelectedCall(call), start);
    }
    if let Some((read, local)) = crate::frame_text_reads::checked_call_checkpoint(callee, args)
        && cached(local)
    {
        visit(DeclaredFrameInput::TypedRuntime(read.cached_path(), local), start);
    } else {
        crate::runtime_calls::visit_checked_call_facades(body, callee, args, |path, position| {
            let input = match (site, position) {
                (Some(_), Some(position)) => DeclaredFrameInput::PositionedRuntime(path, position),
                _ => DeclaredFrameInput::Runtime(path),
            };
            visit(input, start);
        });
    }
    crate::provider_calls::visit_authority_calls(body, callee, args, destination, |path| {
        visit(DeclaredFrameInput::Runtime(path), start);
    });
    if let Some(clone) = crate::frame_clone_uses::checked_clone(callee, args, start) {
        visit(DeclaredFrameInput::Clone(clone), start);
    }
    if let Some(copy) = crate::frame_collection_uses::checked_span_buffer_copy(body, callee, args, start) {
        visit(DeclaredFrameInput::Collection(copy), start);
    }
    let future = site.filter(|_| {
        destination
            .and_then(whole_slot)
            .is_some_and(|slot| future_result_type(&body.locals[slot].ty))
    });
    if let Some(frame_walk::ReachedStatement { position, branches, .. }) = future
        && let Some(mut call) = native_call(body, callee, args, destination, start)
        && matches!(
            call.target.kind,
            SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method | SemanticSourceTargetKind::RustItem
        )
    {
        call.future_site = Some(internal_models_native::namespace_nominal_records::CheckedFutureSite {
            statement: position,
            branches: branches.to_vec(),
        });
        visit(DeclaredFrameInput::SelectedCall(call), start);
    } else {
        visit(DeclaredFrameInput::Call(callee, args, destination), start);
    }
}
