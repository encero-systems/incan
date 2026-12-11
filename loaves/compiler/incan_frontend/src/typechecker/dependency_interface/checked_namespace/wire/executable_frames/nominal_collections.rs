//! Encode checked collection declaration facts beside a namespace's executable owners.

use incan_semantics_core::encode_incan_symbol_identity;
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, CollectionCallFacts, CollectionCallKind, ExternalUseOrder, FrameFieldRead, NominalFrameVersion,
};

use super::{Cell, Project, restore_identity};

/// Encode which independently stored declaration follows in checked evaluation order.
pub(super) fn project_external_order(order: &ExternalUseOrder) -> Cell {
    let tag = match order {
        ExternalUseOrder::Runtime => 0usize,
        ExternalUseOrder::Native => 1,
        ExternalUseOrder::Collection => 2,
    };
    tag.project()
}

/// Restore the checked effect family at one position in the declaration merge.
pub(super) fn restore_external_order(tag: Cell) -> Result<ExternalUseOrder, String> {
    match usize::restore(tag)? {
        0 => Ok(ExternalUseOrder::Runtime),
        1 => Ok(ExternalUseOrder::Native),
        2 => Ok(ExternalUseOrder::Collection),
        _ => Err("unknown namespace external effect order".into()),
    }
}

/// Place a typed collection effect at the same slot and byte offset as its checked producer.
pub(super) fn project_collection_call(call: &CollectionCallFacts, version: NominalFrameVersion) -> Cell {
    let tag = match call.kind {
        CollectionCallKind::Empty => 0usize,
        CollectionCallKind::Elements => 1,
        CollectionCallKind::Contains => 2,
        CollectionCallKind::IteratorStart => 3,
        CollectionCallKind::IteratorNext => 4,
        CollectionCallKind::Length(_) => 5,
        CollectionCallKind::DictionaryDefault(_) => 6,
        CollectionCallKind::WriteIndex { .. } => 7,
        CollectionCallKind::SliceCursor { .. } => 8,
        CollectionCallKind::ClonePlace(_) => 9,
        CollectionCallKind::HashLiteral { .. } => 10,
        CollectionCallKind::StoreField { .. } => 11,
        CollectionCallKind::BorrowedCursor { .. } => 12,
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
            | CollectionCallKind::DictionaryDefault(fields)
            | CollectionCallKind::ClonePlace(fields)
            | CollectionCallKind::HashLiteral { fields, .. }
            | CollectionCallKind::StoreField { fields, .. }
            | CollectionCallKind::BorrowedCursor { fields, .. }
            | CollectionCallKind::WriteIndex { fields, .. } => fields.as_slice(),
            _ => &[],
        };
        row.push(project_fields(fields));
    }
    if version.has_collection_access() {
        let item = match call.kind {
            CollectionCallKind::SliceCursor { item } | CollectionCallKind::BorrowedCursor { item, .. } => Some(item),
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
            _ => Vec::new(),
        };
        row.push(Cell::List(inputs));
    }
    Cell::Tuple(row)
}

/// Restore the checked collection operation before placing its type and runtime signature.
pub(super) fn restore_collection_call(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<CollectionCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace list operation".into());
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
    let kind = match usize::restore(tag)? {
        0 => CollectionCallKind::Empty,
        1 => CollectionCallKind::Elements,
        2 => CollectionCallKind::Contains,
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
            CollectionCallKind::WriteIndex {
                fields: std::mem::take(&mut selectors),
                value,
                index: index.ok_or("missing indexed collection write key")?,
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
        11 if version.has_collection_access() && !selectors.is_empty() => {
            let [entry] = std::mem::take(&mut inputs)
                .try_into()
                .map_err(|_| "invalid collection field store arity")?;
            let (value, extra) = restore_text_inputs(entry)?;
            if extra.is_some() {
                return Err("unexpected second collection field input".into());
            }
            CollectionCallKind::StoreField {
                fields: std::mem::take(&mut selectors),
                value,
            }
        }
        12 if version.has_native_operands() => CollectionCallKind::BorrowedCursor {
            fields: std::mem::take(&mut selectors),
            item: item.take().ok_or("missing namespace borrowed cursor item slot")?,
        },
        _ => return Err("unknown namespace list operation".into()),
    };
    if !selectors.is_empty() {
        return Err("unexpected namespace list field selections".into());
    }
    if item.is_some() {
        return Err("unexpected namespace cursor item slot".into());
    }
    if !inputs.is_empty() {
        return Err("unexpected indexed collection write inputs".into());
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
    Ok(CollectionCallFacts {
        kind,
        local: usize::restore(local)?,
        start: usize::restore(start)?,
        text_literal,
    })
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
                    encode_incan_symbol_identity(&field.identity).project(),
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

/// Restore one exact nonstructural field selector without admitting an unproven source spelling.
fn restore_list_field(value: Cell) -> Result<FrameFieldRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace list field".into());
    };
    let [name, identity] = fields.try_into().map_err(|_| "invalid namespace list field tuple")?;
    let name = String::restore(name)?;
    let identity = restore_identity(&String::restore(identity)?)?;
    if name.is_empty() || identity.kind != incan_semantics_core::SemanticSourceTargetKind::Field {
        return Err("invalid namespace list field authority".into());
    }
    Ok(FrameFieldRead { name, identity })
}
