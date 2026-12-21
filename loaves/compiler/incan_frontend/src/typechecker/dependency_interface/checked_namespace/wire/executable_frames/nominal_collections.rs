//! Encode checked collection declaration facts beside a namespace's executable owners.

use incan_lang::lang::conventions::NEWTYPE_TUPLE_FIELD;
use incan_lang::lang::surface::{dict_methods, list_methods, set_methods};
use incan_semantics_core::body_ir::FormatStyle;
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolNamespace, encode_checked_declaration_identity};
use internal_models_native::namespace_nominal_records::{
    CarrierWriteVariant, CheckedCollectionMethod, CheckedComparison, CheckedOperandAccess, CheckedSequenceBuiltin,
    CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind, CollectionMethodFacts,
    ExternalUseOrder, FrameFieldRead, FrameFormatFacts, FrozenGeneratorFacts, NativeOperandFacts, NominalFrameVersion,
    OwnedCloneFacts, OwnedCloneKind,
};

use super::{Cell, Project, native_calls, restore_identity, spread_entries};

#[path = "nominal_collection_admission.rs"]
mod admission;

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
    let mut row = vec![
        collection_tag(&call.kind).project(),
        call.local.project(),
        call.start.project(),
        call.text_literal.project(),
    ];
    project_collection_fields(call, version, &mut row);
    project_collection_operands(call, version, &mut row);
    Cell::Tuple(row)
}

/// Select the operation tag carried by the historical frame dictionaries.
fn collection_tag(kind: &CollectionCallKind) -> usize {
    match kind {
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
        CollectionCallKind::IndexedCompare { comparison, .. } => 57 + comparison_tag(*comparison),
        CollectionCallKind::IndexedMatch(_) => 63,
        CollectionCallKind::IndexedAssignment(_) => 64,
        CollectionCallKind::ProjectedCursor { writable: false, .. } => 65,
        CollectionCallKind::ProjectedCursor { writable: true, .. } => 66,
        CollectionCallKind::StoreField { .. } => 11,
        CollectionCallKind::BorrowedCursor { .. } => 12,
        CollectionCallKind::Method(method) if method.receiver_index.is_some() => 54,
        CollectionCallKind::Method(method) => match method.method {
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
        CollectionCallKind::CarrierRead(read) => {
            20 + 2 * usize::from(!read.option) + usize::from(read.fallback.is_some())
        }
        CollectionCallKind::Compare { comparison, .. } => 24 + comparison_tag(*comparison),
        CollectionCallKind::ProjectedCompare { comparison, .. } => 42 + comparison_tag(*comparison),
        CollectionCallKind::SequenceBuiltin { builtin, .. } => match builtin {
            CheckedSequenceBuiltin::Sorted => 30,
            CheckedSequenceBuiltin::Sum => 31,
            CheckedSequenceBuiltin::Minimum => 48,
            CheckedSequenceBuiltin::Maximum => 49,
        },
        CollectionCallKind::FrozenSnapshot => 32,
        CollectionCallKind::FrozenGenerator(_) => 68,
        CollectionCallKind::ListGenerator { may_move, .. } => 69 + usize::from(*may_move),
        CollectionCallKind::GeneratorMember(_) => 71,
        CollectionCallKind::GeneratorExpression(_) => 72,
        CollectionCallKind::GeneratorZip(_) => 73,
        CollectionCallKind::Race(_) => 74,
        CollectionCallKind::ContainsOperand { .. } => 75,
        CollectionCallKind::Read {
            operation: CheckedSequenceRead::BorrowElement { mutable, .. },
            ..
        } => 33 + usize::from(*mutable),
        CollectionCallKind::CarrierWrite { variant, .. } => match variant {
            CarrierWriteVariant::Some => 35,
            CarrierWriteVariant::Ok => 36,
            CarrierWriteVariant::Err => 37,
        },
    }
}

/// Encode the source places and selected method associated with a collection operation.
fn project_collection_fields(call: &CollectionCallFacts, version: NominalFrameVersion, row: &mut Vec<Cell>) {
    if version.has_collection_fields() {
        let fields = match &call.kind {
            CollectionCallKind::Length(fields)
            | CollectionCallKind::Contains(fields)
            | CollectionCallKind::ContainsOperand { fields, .. }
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
}

/// Encode the independently typed operands admitted by this frame version in their wire order.
fn project_collection_operands(call: &CollectionCallFacts, version: NominalFrameVersion, row: &mut Vec<Cell>) {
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
            | CollectionCallKind::ContainsOperand { needle: payload, .. }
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
    if version >= NominalFrameVersion::RaceCallbacks {
        row.push(match &call.kind {
            CollectionCallKind::Race(race) => {
                let [left, right] = &race.arms;
                let arm = |arm: &internal_models_native::namespace_nominal_records::CheckedRaceArm| {
                    Cell::Tuple(vec![arm.future.project(), arm.binding.project()])
                };
                Cell::Some(Box::new(Cell::Tuple(vec![
                    arm(left),
                    arm(right),
                    race.statement.project(),
                    Cell::List(
                        race.branches
                            .iter()
                            .map(|branch| super::closure_sites::project_closure_branch(branch, version))
                            .collect(),
                    ),
                ])))
            }
            _ => Cell::None,
        });
    }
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

/// Restore the checked operation from its ordered common and versioned fields.
pub(super) fn restore_collection_call(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<CollectionCallFacts, String> {
    admission::restore_collection_call(value, version)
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
        CheckedTextInput::Static => (4, None, false),
    };
    Cell::Tuple(vec![kind.project(), slot.project(), clone.project()])
}

/// Decode a text input that a collection key or element supplies. Static storage reaches only a call argument.
pub(super) fn restore_text_input(input: Cell) -> Result<CheckedTextInput, String> {
    match decode_text_input(input)? {
        CheckedTextInput::Static => Err("static storage supplies an input outside a call".into()),
        input => Ok(input),
    }
}

/// Decode a call argument's source, which may be static storage once the row's version can name it.
pub(super) fn restore_argument_input(input: Cell, version: NominalFrameVersion) -> Result<CheckedTextInput, String> {
    match decode_text_input(input)? {
        CheckedTextInput::Static if !version.has_storage_places() => {
            Err("call argument names static storage before its version".into())
        }
        input => Ok(input),
    }
}

/// Decode the typed text input with the payload allowed by its exact selector.
fn decode_text_input(input: Cell) -> Result<CheckedTextInput, String> {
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
        (4, None, false) => Ok(CheckedTextInput::Static),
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
