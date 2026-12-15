//! Encode checked collection declaration facts beside a namespace's executable owners.

use incan_lang::lang::conventions::NEWTYPE_TUPLE_FIELD;
use incan_lang::lang::surface::{dict_methods, list_methods, set_methods};
use incan_semantics_core::body_ir::FormatStyle;
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolNamespace, encode_checked_declaration_identity};
use internal_models_native::namespace_nominal_records::{
    CarrierReadFacts, CarrierWriteVariant, CheckedCollectionMethod, CheckedComparison, CheckedOperandAccess,
    CheckedSequenceBuiltin, CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
    CollectionMethodFacts, ExternalUseOrder, FrameFieldRead, FrameFormatFacts, FrozenGeneratorFacts,
    NativeOperandFacts, NominalFrameVersion, OwnedCloneFacts, OwnedCloneKind,
};

use super::{Cell, Project, native_calls, restore_identity, spread_entries};

#[path = "nominal_generator_operations.rs"]
mod generator_operations;

/// Encode which independently stored declaration follows in checked evaluation order.
pub(super) fn project_external_order(order: &ExternalUseOrder) -> Cell {
    let tag = match order {
        ExternalUseOrder::Runtime => 0usize,
        ExternalUseOrder::Native => 1,
        ExternalUseOrder::Collection => 2,
        ExternalUseOrder::OwnedClone => 3,
        ExternalUseOrder::ProjectedClone => 4,
        ExternalUseOrder::StaticWrite => 5,
        ExternalUseOrder::StaticCollectionRead => 6,
    };
    tag.project()
}

/// Restore the checked effect family at one position in the declaration merge.
pub(super) fn restore_external_order(tag: Cell, version: NominalFrameVersion) -> Result<ExternalUseOrder, String> {
    match usize::restore(tag)? {
        0 => Ok(ExternalUseOrder::Runtime),
        1 => Ok(ExternalUseOrder::Native),
        2 => Ok(ExternalUseOrder::Collection),
        3 => Ok(ExternalUseOrder::OwnedClone),
        4 if version.has_projected_clone() => Ok(ExternalUseOrder::ProjectedClone),
        5 if version.has_static_field_writes() => Ok(ExternalUseOrder::StaticWrite),
        6 if version.has_static_collection_reads() => Ok(ExternalUseOrder::StaticCollectionRead),
        _ => Err("unknown namespace external effect order".into()),
    }
}

/// Place a typed collection effect at the same slot and byte offset as its checked producer.
pub(super) fn project_collection_call(call: &CollectionCallFacts, version: NominalFrameVersion) -> Cell {
    let tag = match call.kind {
        CollectionCallKind::Empty => 0usize,
        CollectionCallKind::Elements => 1,
        CollectionCallKind::Contains(_) => 2,
        CollectionCallKind::IteratorStart => 3,
        CollectionCallKind::IteratorNext => 4,
        CollectionCallKind::Length(_) => 5,
        CollectionCallKind::DictionaryDefault(_) => 6,
        CollectionCallKind::WriteIndex { .. } => 7,
        CollectionCallKind::SliceCursor { .. } => 8,
        CollectionCallKind::ClonePlace(_) => 9,
        CollectionCallKind::HashLiteral { .. } => 10,
        CollectionCallKind::SpreadLiteral { .. } => 38,
        CollectionCallKind::Repeat(_) => 50,
        CollectionCallKind::TupleOperand(_) => 51,
        CollectionCallKind::BytesAsSlice(_) => 52,
        CollectionCallKind::ProjectedReturn(_) => 53,
        CollectionCallKind::Enumerate { .. } => 39,
        CollectionCallKind::IndexedFieldValue { returned: false, .. } => 40,
        CollectionCallKind::IndexedFieldValue { returned: true, .. } => 41,
        CollectionCallKind::IndexedOperand(_) => 56,
        CollectionCallKind::IndexedCompare { comparison, .. } => 57 + comparison_tag(comparison),
        CollectionCallKind::IndexedMatch(_) => 63,
        CollectionCallKind::IndexedAssignment(_) => 64,
        CollectionCallKind::ProjectedCursor { writable: false, .. } => 65,
        CollectionCallKind::ProjectedCursor { writable: true, .. } => 66,
        CollectionCallKind::StoreField { .. } => 11,
        CollectionCallKind::BorrowedCursor { .. } => 12,
        CollectionCallKind::Method(ref method) if method.receiver_index.is_some() => 54,
        CollectionCallKind::Method(ref method) => match method.method {
            CheckedCollectionMethod::List(_) => 13,
            CheckedCollectionMethod::Dictionary(_) => 14,
            CheckedCollectionMethod::Set(_) => 15,
        },
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::Index(_),
            ..
        } => 16,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::Slice,
            ..
        } => 17,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::IndexAfterSlice,
            ..
        } => 67,
        CollectionCallKind::Concatenate { .. } => 18,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::BorrowText(_),
            ..
        } => 19,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::MatchIndex(_),
            ..
        } => 55,
        CollectionCallKind::CarrierRead(ref read) => {
            20 + 2 * usize::from(!read.option) + usize::from(read.fallback.is_some())
        }
        CollectionCallKind::Compare { comparison, .. } => 24 + comparison_tag(comparison),
        CollectionCallKind::ProjectedCompare { comparison, .. } => 42 + comparison_tag(comparison),
        CollectionCallKind::SequenceBuiltin { builtin, .. } => match builtin {
            CheckedSequenceBuiltin::Sorted => 30,
            CheckedSequenceBuiltin::Sum => 31,
            CheckedSequenceBuiltin::Minimum => 48,
            CheckedSequenceBuiltin::Maximum => 49,
        },
        CollectionCallKind::FrozenSnapshot => 32,
        CollectionCallKind::FrozenGenerator(_) => 68,
        CollectionCallKind::ListGenerator { may_move, .. } => 69 + usize::from(may_move),
        CollectionCallKind::GeneratorMember(_) => 71,
        CollectionCallKind::GeneratorExpression(_) => 72,
        CollectionCallKind::GeneratorZip(_) => 73,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::BorrowElement { mutable, .. },
            ..
        } => 33 + usize::from(mutable),
        CollectionCallKind::CarrierWrite { variant, .. } => match variant {
            CarrierWriteVariant::Some => 35,
            CarrierWriteVariant::Ok => 36,
            CarrierWriteVariant::Err => 37,
        },
    };
    let mut row = vec![
        tag.project(),
        call.local.project(),
        call.start.project(),
        call.text_literal.project(),
    ];
    if version.has_collection_fields() {
        let fields = match &call.kind {
            CollectionCallKind::Length(fields)
            | CollectionCallKind::Contains(fields)
            | CollectionCallKind::DictionaryDefault(fields)
            | CollectionCallKind::ClonePlace(fields)
            | CollectionCallKind::HashLiteral { fields, .. }
            | CollectionCallKind::SpreadLiteral { fields, .. }
            | CollectionCallKind::StoreField { fields, .. }
            | CollectionCallKind::BorrowedCursor { fields, .. }
            | CollectionCallKind::ListGenerator { fields, .. }
            | CollectionCallKind::Read { fields, .. }
            | CollectionCallKind::WriteIndex { fields, .. }
            | CollectionCallKind::SequenceBuiltin { fields, .. }
            | CollectionCallKind::CarrierWrite { fields, .. } => fields.as_slice(),
            CollectionCallKind::Method(method) => method.fields.as_slice(),
            CollectionCallKind::CarrierRead(read) => read.fields.as_slice(),
            _ => &[],
        };
        row.push(project_fields(fields));
    }
    if version.has_collection_access() {
        let item = match call.kind {
            CollectionCallKind::SliceCursor { item }
            | CollectionCallKind::BorrowedCursor { item, .. }
            | CollectionCallKind::ProjectedCursor { item, .. } => Some(item),
            CollectionCallKind::Method(ref method) => method.result,
            CollectionCallKind::Compare { right, .. } | CollectionCallKind::ProjectedCompare { right, .. } => {
                Some(right)
            }
            _ => None,
        };
        row.push(item.project());
        let inputs = match call.kind {
            CollectionCallKind::WriteIndex { value, index, .. } => {
                vec![project_text_inputs(value, Some(index))]
            }
            CollectionCallKind::HashLiteral { ref entries, .. } => entries
                .iter()
                .map(|&(first, second)| project_text_inputs(first, second))
                .collect(),
            CollectionCallKind::StoreField { value, .. } => vec![project_text_inputs(value, None)],
            CollectionCallKind::Method(ref method) => method
                .receiver_index
                .iter()
                .chain(&method.inputs)
                .map(|&input| project_text_inputs(input, None))
                .collect(),
            CollectionCallKind::Read {
                operation:
                    CheckedSequenceRead::Index(input)
                    | CheckedSequenceRead::BorrowText(input)
                    | CheckedSequenceRead::MatchIndex(input)
                    | CheckedSequenceRead::BorrowElement { key: input, .. },
                ..
            } => vec![project_text_inputs(input, None)],
            CollectionCallKind::Concatenate { inputs } => vec![project_text_inputs(inputs[0], Some(inputs[1]))],
            CollectionCallKind::CarrierRead(ref read) => read
                .fallback
                .map(|input| project_text_inputs(input, None))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        row.push(Cell::List(inputs));
    }
    if version.has_selected_effects() {
        let name = match call.kind {
            CollectionCallKind::Method(ref method) => Some(
                match method.method {
                    CheckedCollectionMethod::List(id) => list_methods::as_str(id),
                    CheckedCollectionMethod::Dictionary(id) => dict_methods::as_str(id),
                    CheckedCollectionMethod::Set(id) => set_methods::as_str(id),
                }
                .to_owned(),
            ),
            _ => None,
        };
        row.push(name.project());
    }
    if version.has_carrier_write() {
        let payload = match &call.kind {
            CollectionCallKind::Repeat(Some(payload))
            | CollectionCallKind::TupleOperand(payload)
            | CollectionCallKind::BytesAsSlice(payload)
            | CollectionCallKind::ProjectedReturn(payload)
            | CollectionCallKind::IndexedOperand(payload)
            | CollectionCallKind::IndexedMatch(payload)
            | CollectionCallKind::ProjectedCursor { source: payload, .. }
            | CollectionCallKind::IndexedFieldValue { source: payload, .. }
            | CollectionCallKind::Enumerate { source: payload }
            | CollectionCallKind::CarrierWrite { payload, .. } => {
                Cell::Some(Box::new(native_calls::project_native_operand(payload, version)))
            }
            CollectionCallKind::StoreField {
                operand: Some(operand), ..
            } if version.has_indexed_write_operands() => {
                Cell::Some(Box::new(native_calls::project_native_operand(operand, version)))
            }
            CollectionCallKind::CarrierRead(read) if version.has_carrier_fallback_operands() => {
                read.fallback_operand.as_ref().map_or(Cell::None, |operand| {
                    Cell::Some(Box::new(native_calls::project_native_operand(operand, version)))
                })
            }
            CollectionCallKind::Method(method) if version.has_projected_vector_methods() => {
                method.receiver_path.as_ref().map_or(Cell::None, |operand| {
                    Cell::Some(Box::new(native_calls::project_native_operand(operand, version)))
                })
            }
            _ => Cell::None,
        };
        row.push(payload);
    }
    if version.has_aggregate_spread() {
        let entries = match &call.kind {
            CollectionCallKind::SpreadLiteral { entries, .. } => entries.as_slice(),
            _ => &[],
        };
        row.push(spread_entries::project(entries, version));
    }
    if version.has_projected_comparisons() {
        row.push(match &call.kind {
            CollectionCallKind::ProjectedCompare {
                fields: [left, right], ..
            } => Cell::Some(Box::new(Cell::Tuple(vec![project_fields(left), project_fields(right)]))),
            _ => Cell::None,
        });
    }
    if version.has_collection_operands() {
        let inputs = match &call.kind {
            CollectionCallKind::Method(method) => method.projected_inputs.as_slice(),
            CollectionCallKind::IndexedCompare { operands, .. } => operands,
            CollectionCallKind::IndexedAssignment(operands) => operands,
            CollectionCallKind::WriteIndex { operands, .. } if version.has_indexed_write_operands() => operands,
            _ => &[],
        };
        row.push(Cell::List(
            inputs
                .iter()
                .map(|operand| native_calls::project_native_operand(operand, version))
                .collect(),
        ));
    }
    if version.has_frozen_observations() {
        row.push(match &call.kind {
            CollectionCallKind::FrozenGenerator(facts) => Cell::Some(Box::new(Cell::Tuple(vec![
                facts.source.project(),
                facts.item.project(),
                facts.statement.project(),
                Cell::List(
                    facts
                        .branches
                        .iter()
                        .map(|branch| super::closure_sites::project_closure_branch(branch, version))
                        .collect(),
                ),
            ]))),
            _ => Cell::None,
        });
    }
    if version.has_generator_operations() {
        row.push(generator_operations::project(&call.kind, version));
    }
    Cell::Tuple(row)
}

/// Use one stable ordering for both whole-slot and projected comparison tags.
pub(super) fn comparison_tag(comparison: CheckedComparison) -> usize {
    match comparison {
        CheckedComparison::Equal => 0,
        CheckedComparison::Unequal => 1,
        CheckedComparison::Less => 2,
        CheckedComparison::LessEqual => 3,
        CheckedComparison::Greater => 4,
        CheckedComparison::GreaterEqual => 5,
    }
}

/// Recover a checked operation from the offset of its assigned tag.
pub(super) fn restore_comparison(offset: usize) -> Result<CheckedComparison, String> {
    match offset {
        0 => Ok(CheckedComparison::Equal),
        1 => Ok(CheckedComparison::Unequal),
        2 => Ok(CheckedComparison::Less),
        3 => Ok(CheckedComparison::LessEqual),
        4 => Ok(CheckedComparison::Greater),
        5 => Ok(CheckedComparison::GreaterEqual),
        _ => Err("invalid namespace comparison operation".into()),
    }
}

/// Restore both canonical paths before a projected comparison consumes them.
fn restore_comparison_fields(field: Cell) -> Result<Option<[Vec<FrameFieldRead>; 2]>, String> {
    let pair = match field {
        Cell::None => return Ok(None),
        Cell::Some(pair) => pair,
        _ => return Err("invalid namespace comparison fields".into()),
    };
    let Cell::Tuple(fields) = *pair else {
        return Err("invalid namespace comparison fields".into());
    };
    let [left, right] = fields
        .try_into()
        .map_err(|_| "invalid namespace comparison operand arity")?;
    let fields = [restore_fields(left)?, restore_fields(right)?];
    if fields.iter().all(Vec::is_empty) {
        return Err("namespace projected comparison lacks a projection".into());
    }
    Ok(Some(fields))
}

/// Restore the checked collection operation before placing its type and runtime signature.
pub(super) fn restore_collection_call(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<CollectionCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace list operation".into());
    };
    let mut generator = if version.has_generator_operations() {
        Some(fields.pop().ok_or("missing namespace generator operation field")?)
    } else {
        None
    };
    let mut frozen_generator = if version.has_frozen_observations() {
        match fields.pop().ok_or("missing namespace frozen generator source")? {
            Cell::None => None,
            Cell::Some(value) => Some(restore_frozen_generator(*value, version)?),
            _ => return Err("invalid namespace frozen generator source".into()),
        }
    } else {
        None
    };
    let mut projected = if version.has_collection_operands() {
        let Some(Cell::List(inputs)) = fields.pop() else {
            return Err("invalid namespace projected collection inputs".into());
        };
        inputs
            .into_iter()
            .map(|input| native_calls::restore_native_operand(input, version))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let mut comparison_fields = if version.has_projected_comparisons() {
        restore_comparison_fields(fields.pop().ok_or("missing namespace comparison fields")?)?
    } else {
        None
    };
    let mut entries = if version.has_aggregate_spread() {
        spread_entries::restore(fields.pop().ok_or("missing namespace spread entries")?, version)?
    } else {
        Vec::new()
    };
    let mut payload = if version.has_carrier_write() {
        match fields.pop().ok_or("missing namespace carrier write field")? {
            Cell::None => None,
            Cell::Some(value) => Some(native_calls::restore_native_operand(*value, version)?),
            _ => return Err("invalid namespace carrier write field".into()),
        }
    } else {
        None
    };
    let mut method = if version.has_selected_effects() {
        Option::<String>::restore(fields.pop().ok_or("missing namespace method selector")?)?
    } else {
        None
    };
    let (mut item, mut inputs) = if version.has_collection_access() {
        let Some(Cell::List(inputs)) = fields.pop() else {
            return Err("invalid indexed collection write inputs".into());
        };
        let item = Option::<usize>::restore(fields.pop().ok_or("missing namespace cursor item slot")?)?;
        (item, inputs)
    } else {
        (None, Vec::new())
    };
    let mut selectors = if version.has_collection_fields() {
        restore_fields(fields.pop().ok_or("missing namespace list field selections")?)?
    } else {
        Vec::new()
    };
    let [tag, local, start, text_literal] = fields
        .try_into()
        .map_err(|_| "invalid namespace list operation fields")?;
    let tag = usize::restore(tag)?;
    let local = usize::restore(local)?;
    let kind = match tag {
        0 => CollectionCallKind::Empty,
        1 => CollectionCallKind::Elements,
        2 if selectors.is_empty() || version.has_sequence_observations() => {
            CollectionCallKind::Contains(std::mem::take(&mut selectors))
        }
        3 if version.has_list_iterators() => CollectionCallKind::IteratorStart,
        4 if version.has_list_iterators() => CollectionCallKind::IteratorNext,
        5 if version.has_collection_fields() && (!selectors.is_empty() || version.has_collection_access()) => {
            CollectionCallKind::Length(std::mem::take(&mut selectors))
        }
        6 if version.has_dictionary_defaults() => CollectionCallKind::DictionaryDefault(std::mem::take(&mut selectors)),
        7 if version.has_collection_access() => {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid indexed collection write arity")?;
            let (value, index) = restore_text_inputs(entry)?;
            let operands = if version.has_indexed_write_operands() {
                if projected.iter().any(|input| input.parameter > 1)
                    || projected.windows(2).any(|pair| pair[0].parameter >= pair[1].parameter)
                {
                    return Err("invalid namespace indexed write operand position".into());
                }
                std::mem::take(&mut projected)
            } else {
                Vec::new()
            };
            CollectionCallKind::WriteIndex {
                fields: std::mem::take(&mut selectors),
                value,
                index: index.ok_or("missing indexed collection write key")?,
                operands,
            }
        }
        8 if version.has_collection_access() => CollectionCallKind::SliceCursor {
            item: item.take().ok_or("missing namespace cursor item slot")?,
        },
        9 if version.has_collection_access() && !selectors.is_empty() => {
            CollectionCallKind::ClonePlace(std::mem::take(&mut selectors))
        }
        10 if version.has_collection_access() => CollectionCallKind::HashLiteral {
            fields: std::mem::take(&mut selectors),
            entries: std::mem::take(&mut inputs)
                .into_iter()
                .map(restore_text_inputs)
                .collect::<Result<_, _>>()?,
        },
        11 if version.has_collection_access() && (!selectors.is_empty() || version.has_aggregate_spread()) => {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid collection field store arity")?;
            let (value, extra) = restore_text_inputs(entry)?;
            let operand = if version.has_indexed_write_operands() {
                payload.take()
            } else {
                None
            };
            if extra.is_some()
                || operand.as_ref().is_some_and(|operand| operand.parameter != 0)
                || (operand.is_none() && selectors.is_empty() && !matches!(value, CheckedTextInput::Local { .. }))
            {
                return Err("unexpected second collection field input".into());
            }
            CollectionCallKind::StoreField {
                fields: std::mem::take(&mut selectors),
                value,
                operand,
            }
        }
        12 if version.has_native_operands() => CollectionCallKind::BorrowedCursor {
            fields: std::mem::take(&mut selectors),
            item: item.take().ok_or("missing namespace borrowed cursor item slot")?,
        },
        13..=15 if version.has_selected_effects() => {
            let mut selected = restore_collection_method(
                tag,
                method.take().ok_or("missing namespace collection method")?,
                std::mem::take(&mut selectors),
                std::mem::take(&mut inputs),
                std::mem::take(&mut projected),
                item.take(),
                false,
            )?;
            if (tag == 13 && version.has_projected_vector_methods()
                || version.has_indexed_hashed_receivers() && selected.method.reads_indexed_hashed_receiver()
                || version.has_writable_indexed_hashed_receivers() && selected.method.mutates_indexed_hashed_receiver())
                && let Some(path) = payload.take()
            {
                if path.parameter != 0
                    || !matches!(path.value, CheckedTextInput::Local { slot, clone: false } if slot == local)
                    || !matches!(path.access, CheckedOperandAccess::IndexedField { borrowed: true })
                    || !selected.fields.is_empty()
                {
                    return Err("invalid namespace projected collection method receiver".into());
                }
                selected.receiver_path = Some(path);
            }
            CollectionCallKind::Method(selected)
        }
        16 | 19 | 55
            if version.has_sequence_reads()
                && (tag == 16
                    || tag == 19 && version.has_source_boundaries()
                    || tag == 55 && version.has_match_indexes()) =>
        {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid collection index read arity")?;
            let (index, extra) = restore_text_inputs(entry)?;
            if extra.is_some() {
                return Err("unexpected second collection index input".into());
            }
            CollectionCallKind::Read {
                fields: std::mem::take(&mut selectors),
                operation: match tag {
                    19 => CheckedSequenceRead::BorrowText(index),
                    55 => CheckedSequenceRead::MatchIndex(index),
                    _ => CheckedSequenceRead::Index(index),
                },
            }
        }
        17 if version.has_sequence_reads() => CollectionCallKind::Read {
            fields: std::mem::take(&mut selectors),
            operation: CheckedSequenceRead::Slice,
        },
        67 if version.has_sliced_index_reads() => CollectionCallKind::Read {
            fields: std::mem::take(&mut selectors),
            operation: CheckedSequenceRead::IndexAfterSlice,
        },
        18 if version.has_sequence_reads() => {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid collection concatenation arity")?;
            let (left, right) = restore_text_inputs(entry)?;
            CollectionCallKind::Concatenate {
                inputs: [left, right.ok_or("missing namespace right concatenation input")?],
            }
        }
        20..=23 if version.has_operand_reads() => {
            let fallback = if tag % 2 == 1 {
                let [entry] = std::mem::take(&mut inputs)
                    .try_into()
                    .map_err(|_| "invalid namespace carrier fallback arity")?;
                let (value, extra) = restore_text_inputs(entry)?;
                if extra.is_some() {
                    return Err("unexpected second namespace carrier fallback input".into());
                }
                Some(value)
            } else {
                None
            };
            let fallback_operand = if fallback.is_some() && version.has_carrier_fallback_operands() {
                let operand = payload.take();
                if operand.as_ref().is_some_and(|operand| operand.parameter != 0) {
                    return Err("namespace carrier read must select its sole default".into());
                }
                operand
            } else {
                None
            };
            CollectionCallKind::CarrierRead(CarrierReadFacts {
                fields: std::mem::take(&mut selectors),
                option: tag <= 21,
                fallback,
                fallback_operand,
            })
        }
        24..=29 if version.has_sequence_operations() => CollectionCallKind::Compare {
            right: item.take().ok_or("missing namespace right comparison slot")?,
            comparison: restore_comparison(tag - 24)?,
        },
        30..=31 if version.has_sequence_operations() => CollectionCallKind::SequenceBuiltin {
            fields: std::mem::take(&mut selectors),
            builtin: if tag == 30 {
                CheckedSequenceBuiltin::Sorted
            } else {
                CheckedSequenceBuiltin::Sum
            },
        },
        32 if version.has_sequence_operations() => CollectionCallKind::FrozenSnapshot,
        33..=34 if version.has_projected_reads() => {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid indexed alias arity")?;
            let (key, extra) = restore_text_inputs(entry)?;
            if extra.is_some() {
                return Err("unexpected second indexed alias input".into());
            }
            CollectionCallKind::Read {
                fields: std::mem::take(&mut selectors),
                operation: CheckedSequenceRead::BorrowElement {
                    key,
                    mutable: tag == 34,
                },
            }
        }
        35..=37 if version.has_carrier_write() => {
            let payload = payload.take().ok_or("missing namespace carrier write payload")?;
            if payload.parameter != 0 {
                return Err("namespace carrier write must select its sole payload".into());
            }
            CollectionCallKind::CarrierWrite {
                fields: std::mem::take(&mut selectors),
                variant: match tag {
                    35 => CarrierWriteVariant::Some,
                    36 => CarrierWriteVariant::Ok,
                    _ => CarrierWriteVariant::Err,
                },
                payload,
            }
        }
        38 if version.has_aggregate_spread() => {
            if !version.has_typed_hash_entries()
                && !entries.iter().any(|entry| {
                    matches!(
                        entry,
                        internal_models_native::namespace_nominal_records::CheckedLiteralEntry::Spread(_)
                    )
                })
            {
                return Err("namespace aggregate splice is missing its spread".into());
            }
            if entries.is_empty() {
                return Err("namespace typed literal has no entries".into());
            }
            CollectionCallKind::SpreadLiteral {
                fields: std::mem::take(&mut selectors),
                entries: std::mem::take(&mut entries),
            }
        }
        39 if version.has_enumeration() => {
            let source = payload.take().ok_or("missing namespace enumeration operand")?;
            if source.parameter != 0 {
                return Err("invalid namespace enumeration operand".into());
            }
            CollectionCallKind::Enumerate { source }
        }
        57..=62 if version.has_indexed_value_operands() => {
            let operands: [NativeOperandFacts; 2] = std::mem::take(&mut projected)
                .try_into()
                .map_err(|_| "invalid namespace indexed comparison arity")?;
            let is_element =
                |access| matches!(access, CheckedOperandAccess::Index { .. }) && version.has_element_comparisons();
            let is_indexed = |access| matches!(access, CheckedOperandAccess::IndexedField { .. }) || is_element(access);
            if !operands.iter().enumerate().all(|(ordinal, operand)| {
                operand.parameter == ordinal
                    && match operand.value {
                        CheckedTextInput::Local { .. } => {
                            operand.access == CheckedOperandAccess::Direct || is_indexed(operand.access)
                        }
                        CheckedTextInput::Literal | CheckedTextInput::Frozen => {
                            operand.access == CheckedOperandAccess::Direct && operand.fields.is_empty()
                        }
                        CheckedTextInput::Other => false,
                    }
            }) || !operands.iter().any(|operand| is_indexed(operand.access))
            {
                return Err("invalid namespace indexed comparison".into());
            }
            CollectionCallKind::IndexedCompare {
                comparison: restore_comparison(tag - 57)?,
                operands,
            }
        }
        56 if version.has_indexed_value_operands() => {
            let input = payload.take().ok_or("missing namespace indexed value operand")?;
            if !matches!(input.access, CheckedOperandAccess::IndexedField { .. }) || input.parameter != 0 {
                return Err("invalid namespace indexed value operand".into());
            }
            CollectionCallKind::IndexedOperand(input)
        }
        63 if version.has_indexed_matches() => {
            let input = payload.take().ok_or("missing namespace indexed match operand")?;
            if input.parameter != 0
                || !matches!(input.access, CheckedOperandAccess::IndexedField { .. })
                || !matches!(input.value, CheckedTextInput::Local { slot, .. } if slot == local)
            {
                return Err("invalid namespace indexed match operand".into());
            }
            CollectionCallKind::IndexedMatch(input)
        }
        64 if version.has_nested_assignments() => {
            let operands = std::mem::take(&mut projected);
            let target = match operands.as_slice() {
                [target] => target,
                [target, value] if value.parameter == 1 => target,
                _ => return Err("invalid namespace indexed assignment arity".into()),
            };
            if target.parameter != 0
                || !matches!(target.access, CheckedOperandAccess::IndexedField { borrowed: false })
                || !matches!(target.value, CheckedTextInput::Local { slot, clone: false } if slot == local)
            {
                return Err("invalid namespace indexed assignment place".into());
            }
            CollectionCallKind::IndexedAssignment(operands)
        }
        65 | 66 if version.has_projected_cursors() => {
            let writable = tag == 66;
            let source = payload.take().ok_or("namespace projected cursor has no source path")?;
            if source.parameter != 0
                || !matches!(source.value, CheckedTextInput::Local { slot, clone: false } if slot == local)
                || !matches!(
                    source.access,
                    CheckedOperandAccess::IndexedField { borrowed: true } | CheckedOperandAccess::Slice
                )
                || writable && source.access == CheckedOperandAccess::Slice
            {
                return Err("invalid namespace projected cursor source".into());
            }
            CollectionCallKind::ProjectedCursor {
                source,
                item: item.take().ok_or("namespace projected cursor has no item slot")?,
                writable,
            }
        }
        40..=41 if version.has_indexed_fields() => {
            let source = payload.take().ok_or("missing namespace indexed field value")?;
            if source.parameter != 0 || !matches!(source.access, CheckedOperandAccess::IndexedField { .. }) {
                return Err("invalid namespace indexed field value".into());
            }
            CollectionCallKind::IndexedFieldValue {
                source,
                returned: tag == 41,
            }
        }
        42..=47 if version.has_projected_comparisons() => CollectionCallKind::ProjectedCompare {
            right: item.take().ok_or("missing namespace right comparison slot")?,
            comparison: restore_comparison(tag - 42)?,
            fields: comparison_fields
                .take()
                .ok_or("missing namespace comparison operand projections")?,
        },
        48..=49 if version.has_scalar_selections() => CollectionCallKind::SequenceBuiltin {
            fields: std::mem::take(&mut selectors),
            builtin: if tag == 48 {
                CheckedSequenceBuiltin::Minimum
            } else {
                CheckedSequenceBuiltin::Maximum
            },
        },
        50 if version.has_static_collection_reads() => {
            if payload.as_ref().is_some_and(|payload| payload.parameter != 0) {
                return Err("invalid namespace list repeat operand".into());
            }
            CollectionCallKind::Repeat(payload.take())
        }
        51 if version.has_aggregate_operands() => {
            CollectionCallKind::TupleOperand(payload.take().ok_or("missing namespace tuple operand")?)
        }
        52 if version.has_aggregate_operands() => {
            let input = payload.take().ok_or("missing namespace byte slice source")?;
            if input.parameter != 0 {
                return Err("invalid namespace byte slice source".into());
            }
            CollectionCallKind::BytesAsSlice(input)
        }
        53 if version.has_aggregate_operands() => {
            let input = payload.take().ok_or("missing namespace projected return source")?;
            let same_local = matches!(input.value, CheckedTextInput::Local { slot, .. } if slot == local);
            let literal = local == 0 && matches!(input.access, CheckedOperandAccess::BytesLiteral { .. });
            if input.parameter != 0 || !(same_local || literal) {
                return Err("invalid namespace projected return source".into());
            }
            CollectionCallKind::ProjectedReturn(input)
        }
        54 if version.has_indexed_methods() => CollectionCallKind::Method(restore_collection_method(
            13,
            method.take().ok_or("missing namespace indexed collection method")?,
            std::mem::take(&mut selectors),
            std::mem::take(&mut inputs),
            std::mem::take(&mut projected),
            item.take(),
            true,
        )?),
        68 if version.has_frozen_observations() => CollectionCallKind::FrozenGenerator(
            frozen_generator
                .take()
                .ok_or("missing checked frozen generator facts")?,
        ),
        69 | 70 if version.has_list_generator_calls() => CollectionCallKind::ListGenerator {
            fields: std::mem::take(&mut selectors),
            may_move: tag == 70,
        },
        71..=73 if version.has_generator_operations() => generator_operations::restore(
            tag,
            generator.take().ok_or("missing checked generator operation")?,
            version,
        )?,
        _ => return Err("unknown namespace list operation".into()),
    };
    if frozen_generator.is_some() {
        return Err("unexpected namespace frozen generator source".into());
    }
    if generator.is_some_and(|field| !matches!(field, Cell::None)) {
        return Err("unexpected namespace generator operation".into());
    }
    if comparison_fields.is_some() {
        return Err("unexpected namespace comparison operand projections".into());
    }
    if !selectors.is_empty() {
        return Err("unexpected namespace list field selections".into());
    }
    if item.is_some() {
        return Err("unexpected namespace cursor item slot".into());
    }
    if !inputs.is_empty() {
        return Err("unexpected indexed collection write inputs".into());
    }
    if !projected.is_empty() {
        return Err("unexpected namespace projected collection inputs".into());
    }
    if !entries.is_empty() {
        return Err("unexpected namespace aggregate spread entries".into());
    }
    if payload.is_some() {
        return Err("unexpected namespace carrier write payload".into());
    }
    if method.is_some() {
        return Err("unexpected namespace collection method selector".into());
    }
    let text_literal = Option::<usize>::restore(text_literal)?;
    if matches!(kind, CollectionCallKind::Length(_)) && text_literal.is_some() {
        return Err("list length operation names a text literal".into());
    }
    if kind.uses_iterator() && text_literal.is_some() {
        return Err("consuming list iterator operation names a text literal".into());
    }
    if matches!(
        kind,
        CollectionCallKind::SliceCursor { .. } | CollectionCallKind::BorrowedCursor { .. }
    ) && text_literal.is_some()
    {
        return Err("collection cursor names a text literal".into());
    }
    if matches!(kind, CollectionCallKind::ClonePlace(_)) && text_literal.is_some() {
        return Err("collection copy names a text literal".into());
    }
    if matches!(kind, CollectionCallKind::HashLiteral { .. }) && text_literal.is_some() {
        return Err("hashed collection literal names a legacy text literal slot".into());
    }
    if matches!(kind, CollectionCallKind::StoreField { .. }) && text_literal.is_some() {
        return Err("collection field store names a legacy text literal slot".into());
    }
    if matches!(kind, CollectionCallKind::DictionaryDefault(_))
        && text_literal.is_some_and(|position| !(1..=2).contains(&position))
    {
        return Err("dictionary default operation has an invalid text literal slot".into());
    }
    if matches!(kind, CollectionCallKind::WriteIndex { .. }) && text_literal.is_some() {
        return Err("indexed collection write names a legacy text literal slot".into());
    }
    if matches!(
        kind,
        CollectionCallKind::Method(_)
            | CollectionCallKind::Read { .. }
            | CollectionCallKind::Concatenate { .. }
            | CollectionCallKind::Repeat(_)
            | CollectionCallKind::TupleOperand(_)
            | CollectionCallKind::BytesAsSlice(_)
            | CollectionCallKind::ProjectedReturn(_)
            | CollectionCallKind::CarrierRead(_)
            | CollectionCallKind::CarrierWrite { .. }
            | CollectionCallKind::SpreadLiteral { .. }
            | CollectionCallKind::Compare { .. }
            | CollectionCallKind::ProjectedCompare { .. }
            | CollectionCallKind::SequenceBuiltin { .. }
            | CollectionCallKind::FrozenSnapshot
            | CollectionCallKind::FrozenGenerator(_)
            | CollectionCallKind::ListGenerator { .. }
            | CollectionCallKind::GeneratorMember(_)
            | CollectionCallKind::GeneratorExpression(_)
            | CollectionCallKind::GeneratorZip(_)
    ) && text_literal.is_some()
    {
        return Err("collection operation names a legacy text literal slot".into());
    }
    Ok(CollectionCallFacts {
        kind,
        local,
        start: usize::restore(start)?,
        text_literal,
    })
}

/// Restore the baked source carrier and its expansion's checked lexical address.
fn restore_frozen_generator(value: Cell, version: NominalFrameVersion) -> Result<FrozenGeneratorFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace frozen generator facts".into());
    };
    let [source, item, statement, Cell::List(branches)]: [Cell; 4] = fields
        .try_into()
        .map_err(|_| "invalid namespace frozen generator field count")?
    else {
        return Err("invalid namespace frozen generator branches".into());
    };
    Ok(FrozenGeneratorFacts {
        source: IncanType::restore(source)?,
        item: usize::restore(item)?,
        statement: usize::restore(statement)?,
        branches: branches
            .into_iter()
            .map(|branch| super::closure_sites::restore_closure_branch(branch, version))
            .collect::<Result<_, _>>()?,
    })
}

/// Restore the checked method using its registry identity and ordered input carriers.
fn restore_collection_method(
    tag: usize,
    name: String,
    fields: Vec<FrameFieldRead>,
    inputs: Vec<Cell>,
    projected_inputs: Vec<NativeOperandFacts>,
    result: Option<usize>,
    indexed: bool,
) -> Result<CollectionMethodFacts, String> {
    let method = match tag {
        13 => list_methods::from_str(&name)
            .filter(|&id| list_methods::as_str(id) == name)
            .map(CheckedCollectionMethod::List),
        14 => dict_methods::from_str(&name)
            .filter(|&id| dict_methods::as_str(id) == name)
            .map(CheckedCollectionMethod::Dictionary),
        15 => set_methods::from_str(&name)
            .filter(|&id| set_methods::as_str(id) == name)
            .map(CheckedCollectionMethod::Set),
        _ => None,
    }
    .ok_or("invalid namespace collection method")?;
    let mut inputs: Vec<_> = inputs
        .into_iter()
        .map(|cell| {
            let (input, extra) = restore_text_inputs(cell)?;
            if extra.is_some() {
                return Err("unexpected second collection method input".into());
            }
            Ok(input)
        })
        .collect::<Result<_, String>>()?;
    let receiver_index = if indexed {
        if inputs.is_empty() || !method.mutates_indexed_list() {
            return Err("invalid namespace indexed mutable collection receiver".into());
        }
        Some(inputs.remove(0))
    } else {
        None
    };
    // A direct checked dereference can retain a local where the written argument had no direct slot.
    if projected_inputs.iter().any(|input| {
        inputs.get(input.parameter).is_none_or(|written| {
            input.access == CheckedOperandAccess::Direct && input.fields.is_empty() && input.value == *written
        })
    }) || projected_inputs
        .windows(2)
        .any(|pair| pair[0].parameter >= pair[1].parameter)
    {
        return Err("invalid namespace projected collection operand position".into());
    }
    Ok(CollectionMethodFacts {
        fields,
        receiver_index,
        receiver_path: None,
        method,
        inputs,
        projected_inputs,
        result,
    })
}

/// Retain the local, field path and exact selection of each formatting site.
pub(super) fn project_formats(formats: &[FrameFormatFacts], version: NominalFrameVersion) -> Cell {
    Cell::List(
        formats
            .iter()
            .map(|format| {
                let style = match format.style {
                    FormatStyle::Display => 0usize,
                    FormatStyle::Debug => 1,
                    FormatStyle::TypeParameterDisplay => 2,
                };
                let mut fields = vec![
                    format.local.project(),
                    format.start.project(),
                    style.project(),
                    project_fields(&format.fields),
                ];
                if version.has_frozen_observations() {
                    fields.push(super::clone_calls::project_place_steps(&format.indexed, version));
                }
                Cell::Tuple(fields)
            })
            .collect(),
    )
}

/// Read format sites owned by just the enclosing callable or lifted evaluator.
pub(super) fn restore_formats(value: Cell, version: NominalFrameVersion) -> Result<Vec<FrameFormatFacts>, String> {
    let Cell::List(formats) = value else {
        return Err("invalid namespace format list".into());
    };
    formats
        .into_iter()
        .map(|value| {
            let Cell::Tuple(mut fields) = value else {
                return Err("invalid namespace format row".into());
            };
            let indexed = if version.has_frozen_observations() {
                super::clone_calls::restore_place_steps(
                    fields.pop().ok_or("missing namespace indexed format projection")?,
                    version,
                )?
            } else {
                Vec::new()
            };
            let [local, start, style, fields] = fields.try_into().map_err(|_| "invalid namespace format fields")?;
            let style = match usize::restore(style)? {
                0 => FormatStyle::Display,
                1 => FormatStyle::Debug,
                2 => FormatStyle::TypeParameterDisplay,
                _ => return Err("unknown namespace format style".into()),
            };
            let fields = restore_fields(fields)?;
            if !indexed.is_empty() && (!fields.is_empty() || !indexed.iter().any(|step| step.index_input().is_some())) {
                return Err("invalid namespace indexed format projection".into());
            }
            Ok(FrameFormatFacts {
                local: usize::restore(local)?,
                start: usize::restore(start)?,
                style,
                fields,
                indexed,
            })
        })
        .collect()
}

/// Write the checked placements of value copies before their owner is opened.
pub(super) fn project_owned_clones(clones: &[OwnedCloneFacts], version: NominalFrameVersion) -> Cell {
    Cell::List(
        clones
            .iter()
            .map(|clone| {
                let kind = match clone.kind {
                    OwnedCloneKind::Value => 0usize,
                    OwnedCloneKind::Pattern => 1,
                    OwnedCloneKind::DisplayText => 2,
                };
                let mut fields = vec![
                    clone.local.project(),
                    clone.start.project(),
                    kind.project(),
                    project_fields(&clone.fields),
                ];
                if version.has_collection_operands() {
                    fields.push(clone.tuple_slot.project());
                }
                Cell::Tuple(fields)
            })
            .collect(),
    )
}

/// Read value and pattern copies in checked evaluation order.
pub(super) fn restore_owned_clones(value: Cell, version: NominalFrameVersion) -> Result<Vec<OwnedCloneFacts>, String> {
    let Cell::List(clones) = value else {
        return Err("invalid namespace owned copy list".into());
    };
    clones
        .into_iter()
        .map(|value| {
            let Cell::Tuple(mut fields) = value else {
                return Err("invalid namespace owned copy row".into());
            };
            let tuple_slot = if version.has_collection_operands() {
                Option::<usize>::restore(fields.pop().ok_or("missing namespace copied tuple slot")?)?
            } else {
                None
            };
            let [local, start, kind, fields] = fields.try_into().map_err(|_| "invalid namespace owned copy fields")?;
            let kind = match usize::restore(kind)? {
                0 => OwnedCloneKind::Value,
                1 => OwnedCloneKind::Pattern,
                2 => OwnedCloneKind::DisplayText,
                _ => return Err("unknown namespace owned copy boundary".into()),
            };
            let fields = restore_fields(fields)?;
            if kind == OwnedCloneKind::Pattern && (!fields.is_empty() || tuple_slot.is_some()) {
                return Err("namespace payload copy must select a whole local".into());
            }
            Ok(OwnedCloneFacts {
                local: usize::restore(local)?,
                start: usize::restore(start)?,
                kind,
                fields,
                tuple_slot,
            })
        })
        .collect()
}

/// Project the first evaluated input and the optional second input of an entry.
fn project_text_inputs(first: CheckedTextInput, second: Option<CheckedTextInput>) -> Cell {
    let second = second.map_or(Cell::None, |input| Cell::Some(Box::new(project_text_input(input))));
    Cell::Tuple(vec![project_text_input(first), second])
}

/// Restore the same checked text operands in declaration order.
fn restore_text_inputs(entry: Cell) -> Result<(CheckedTextInput, Option<CheckedTextInput>), String> {
    let Cell::Tuple(entry) = entry else {
        return Err("invalid collection entry inputs".into());
    };
    let [first, second] = entry.try_into().map_err(|_| "invalid collection entry input fields")?;
    let second = match second {
        Cell::None => None,
        Cell::Some(input) => Some(restore_text_input(*input)?),
        _ => return Err("invalid optional collection entry input".into()),
    };
    Ok((restore_text_input(first)?, second))
}

/// Encode a checked indexed operand's text materialization without carrying its executable value.
pub(super) fn project_text_input(input: CheckedTextInput) -> Cell {
    let (kind, slot, clone) = match input {
        CheckedTextInput::Other => (0usize, None, false),
        CheckedTextInput::Literal => (1, None, false),
        CheckedTextInput::Frozen => (2, None, false),
        CheckedTextInput::Local { slot, clone } => (3, Some(slot), clone),
    };
    Cell::Tuple(vec![kind.project(), slot.project(), clone.project()])
}

/// Decode the typed text input with the payload allowed by its exact selector.
pub(super) fn restore_text_input(input: Cell) -> Result<CheckedTextInput, String> {
    let Cell::Tuple(fields) = input else {
        return Err("invalid indexed collection write input".into());
    };
    let [kind, slot, clone] = fields
        .try_into()
        .map_err(|_| "invalid indexed collection write input fields")?;
    match (
        usize::restore(kind)?,
        Option::<usize>::restore(slot)?,
        bool::restore(clone)?,
    ) {
        (0, None, false) => Ok(CheckedTextInput::Other),
        (1, None, false) => Ok(CheckedTextInput::Literal),
        (2, None, false) => Ok(CheckedTextInput::Frozen),
        (3, Some(slot), clone) => Ok(CheckedTextInput::Local { slot, clone }),
        _ => Err("invalid indexed collection write input selector".into()),
    }
}

/// Encode a checked nominal field path in source projection order.
pub(super) fn project_fields(fields: &[FrameFieldRead]) -> Cell {
    Cell::List(
        fields
            .iter()
            .map(|field| {
                Cell::Tuple(vec![
                    field.name.project(),
                    encode_checked_declaration_identity(&field.identity).project(),
                ])
            })
            .collect(),
    )
}

/// Restore the checked nominal field path before resolving its native storage types.
pub(super) fn restore_fields(value: Cell) -> Result<Vec<FrameFieldRead>, String> {
    let Cell::List(selectors) = value else {
        return Err("invalid namespace field selections".into());
    };
    selectors.into_iter().map(restore_list_field).collect()
}

/// Restore an exact named field or the checked newtype owner's sole underlying slot.
fn restore_list_field(value: Cell) -> Result<FrameFieldRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace list field".into());
    };
    let [name, identity] = fields.try_into().map_err(|_| "invalid namespace list field tuple")?;
    let name = String::restore(name)?;
    let identity = restore_identity(&String::restore(identity)?)?;
    let named_field = !name.is_empty() && identity.kind == SemanticSourceTargetKind::Field;
    let newtype_slot = name == NEWTYPE_TUPLE_FIELD
        && identity.kind == SemanticSourceTargetKind::Newtype
        && identity.namespace == SymbolNamespace::OrdinaryLexical;
    if !named_field && !newtype_slot {
        return Err("invalid namespace list field authority".into());
    }
    Ok(FrameFieldRead { name, identity })
}
