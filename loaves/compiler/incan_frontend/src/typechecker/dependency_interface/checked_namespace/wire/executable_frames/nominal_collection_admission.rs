//! Restore typed collection facts from the ordered namespace fields.

use internal_models_native::namespace_nominal_records::{
    CarrierReadFacts, CarrierWriteVariant, CheckedLiteralEntry, CheckedOperandAccess, CheckedSequenceBuiltin,
    CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
    FrozenGeneratorFacts, NativeOperandFacts, NominalFrameVersion,
};

use super::{
    Cell, Project, generator_operations, native_calls, restore_collection_method, restore_comparison,
    restore_comparison_fields, restore_fields, restore_frozen_generator, restore_text_inputs, spread_entries,
};

/// Restore the checked collection operation before placing its type and runtime signature.
pub(super) fn restore_collection_call(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<CollectionCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace list operation".into());
    };
    let race = if version >= NominalFrameVersion::RaceCallbacks {
        match fields.pop().ok_or("missing namespace race operation")? {
            Cell::None => None,
            Cell::Some(race) => Some(restore_race(*race, version)?),
            _ => return Err("invalid namespace race operation".into()),
        }
    } else {
        None
    };
    let generator = if version.has_generator_operations() {
        Some(fields.pop().ok_or("missing namespace generator operation field")?)
    } else {
        None
    };
    let frozen_generator = if version.has_frozen_observations() {
        match fields.pop().ok_or("missing namespace frozen generator source")? {
            Cell::None => None,
            Cell::Some(value) => Some(restore_frozen_generator(*value, version)?),
            _ => return Err("invalid namespace frozen generator source".into()),
        }
    } else {
        None
    };
    let projected = if version.has_collection_operands() {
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
    let comparison_fields = if version.has_projected_comparisons() {
        restore_comparison_fields(fields.pop().ok_or("missing namespace comparison fields")?)?
    } else {
        None
    };
    let entries = if version.has_aggregate_spread() {
        spread_entries::restore(fields.pop().ok_or("missing namespace spread entries")?, version)?
    } else {
        Vec::new()
    };
    let payload = if version.has_carrier_write() {
        match fields.pop().ok_or("missing namespace carrier write field")? {
            Cell::None => None,
            Cell::Some(value) => Some(native_calls::restore_native_operand(*value, version)?),
            _ => return Err("invalid namespace carrier write field".into()),
        }
    } else {
        None
    };
    let method = if version.has_selected_effects() {
        Option::<String>::restore(fields.pop().ok_or("missing namespace method selector")?)?
    } else {
        None
    };
    let (item, inputs) = if version.has_collection_access() {
        let Some(Cell::List(inputs)) = fields.pop() else {
            return Err("invalid indexed collection write inputs".into());
        };
        let item = Option::<usize>::restore(fields.pop().ok_or("missing namespace cursor item slot")?)?;
        (item, inputs)
    } else {
        (None, Vec::new())
    };
    let selectors = if version.has_collection_fields() {
        restore_fields(fields.pop().ok_or("missing namespace list field selections")?)?
    } else {
        Vec::new()
    };
    let [tag, local, start, text_literal] = fields
        .try_into()
        .map_err(|_| "invalid namespace list operation fields")?;
    let tag = usize::restore(tag)?;
    let local = usize::restore(local)?;
    let mut payload = CollectionPayload {
        race,
        generator,
        frozen_generator,
        projected,
        comparison_fields,
        entries,
        payload,
        method,
        item,
        inputs,
        selectors,
    };
    let kind = payload.restore_kind(tag, local, version)?;
    payload.require_consumed()?;
    let text_literal = Option::<usize>::restore(text_literal)?;
    validate_text_literal(&kind, text_literal)?;
    Ok(CollectionCallFacts {
        kind,
        local,
        start: usize::restore(start)?,
        text_literal,
    })
}

/// Versioned optional fields borrowed or consumed by the selected operation. Admission must account for each
/// populated field before accepting the core operation.
struct CollectionPayload {
    race: Option<internal_models_native::namespace_nominal_records::CheckedRace>,
    generator: Option<Cell>,
    frozen_generator: Option<FrozenGeneratorFacts>,
    projected: Vec<NativeOperandFacts>,
    comparison_fields: Option<[Vec<FrameFieldRead>; 2]>,
    entries: Vec<CheckedLiteralEntry>,
    payload: Option<NativeOperandFacts>,
    method: Option<String>,
    item: Option<usize>,
    inputs: Vec<Cell>,
    selectors: Vec<FrameFieldRead>,
}

impl CollectionPayload {
    /// Route the existing wire tags to the corresponding checked operation family.
    fn restore_kind(
        &mut self,
        tag: usize,
        local: usize,
        version: NominalFrameVersion,
    ) -> Result<CollectionCallKind, String> {
        match tag {
            0..=15 => self.basic_collection_call(tag, local, version),
            16..=34 | 55 | 67 => self.sequence_call(tag, version),
            35..=53 => self.aggregate_call(tag, local, version),
            56..=66 => self.indexed_call(tag, local, version),
            54 | 68..=73 => self.generator_call(tag, version),
            74 if version >= NominalFrameVersion::RaceCallbacks => self
                .race
                .take()
                .map(CollectionCallKind::Race)
                .ok_or("missing checked race selection".into()),
            75 if version.has_carrier_write() && (self.selectors.is_empty() || version.has_sequence_observations()) => {
                let needle = self.payload.take().ok_or("missing checked membership needle")?;
                if needle.parameter != 0 {
                    return Err("invalid checked membership needle slot".into());
                }
                Ok(CollectionCallKind::ContainsOperand {
                    fields: std::mem::take(&mut self.selectors),
                    needle,
                })
            }
            _ => Err("unknown namespace list operation".into()),
        }
    }

    /// Restore initial collection slots and versioned method projections.
    fn basic_collection_call(
        &mut self,
        tag: usize,
        local: usize,
        version: NominalFrameVersion,
    ) -> Result<CollectionCallKind, String> {
        Ok(match tag {
            0 => CollectionCallKind::Empty,
            1 => CollectionCallKind::Elements,
            2 if self.selectors.is_empty() || version.has_sequence_observations() => {
                CollectionCallKind::Contains(std::mem::take(&mut self.selectors))
            }
            3 if version.has_list_iterators() => CollectionCallKind::IteratorStart,
            4 if version.has_list_iterators() => CollectionCallKind::IteratorNext,
            5 if version.has_collection_fields() && (!self.selectors.is_empty() || version.has_collection_access()) => {
                CollectionCallKind::Length(std::mem::take(&mut self.selectors))
            }
            6 if version.has_dictionary_defaults() => {
                CollectionCallKind::DictionaryDefault(std::mem::take(&mut self.selectors))
            }
            7 if version.has_collection_access() => {
                let [entry] = std::mem::take(&mut self.inputs)
                    .try_into()
                    .map_err(|_| "invalid indexed collection write arity")?;
                let (value, index) = restore_text_inputs(entry)?;
                let operands = if version.has_indexed_write_operands() {
                    if self.projected.iter().any(|input| input.parameter > 1)
                        || self
                            .projected
                            .windows(2)
                            .any(|pair| pair[0].parameter >= pair[1].parameter)
                    {
                        return Err("invalid namespace indexed write operand position".into());
                    }
                    std::mem::take(&mut self.projected)
                } else {
                    Vec::new()
                };
                CollectionCallKind::WriteIndex {
                    fields: std::mem::take(&mut self.selectors),
                    value,
                    index: index.ok_or("missing indexed collection write key")?,
                    operands,
                }
            }
            8 if version.has_collection_access() => CollectionCallKind::SliceCursor {
                item: self.item.take().ok_or("missing namespace cursor item slot")?,
            },
            9 if version.has_collection_access() => CollectionCallKind::ClonePlace(std::mem::take(&mut self.selectors)),
            10 if version.has_collection_access() => CollectionCallKind::HashLiteral {
                fields: std::mem::take(&mut self.selectors),
                entries: std::mem::take(&mut self.inputs)
                    .into_iter()
                    .map(restore_text_inputs)
                    .collect::<Result<_, _>>()?,
            },
            11 if version.has_collection_access() && (!self.selectors.is_empty() || version.has_aggregate_spread()) => {
                let [entry] = std::mem::take(&mut self.inputs)
                    .try_into()
                    .map_err(|_| "invalid collection field store arity")?;
                let (value, extra) = restore_text_inputs(entry)?;
                let operand = if version.has_indexed_write_operands() {
                    self.payload.take()
                } else {
                    None
                };
                if extra.is_some()
                    || operand.as_ref().is_some_and(|operand| operand.parameter != 0)
                    || (operand.is_none()
                        && self.selectors.is_empty()
                        && !matches!(value, CheckedTextInput::Local { .. }))
                {
                    return Err("unexpected second collection field input".into());
                }
                CollectionCallKind::StoreField {
                    fields: std::mem::take(&mut self.selectors),
                    value,
                    operand,
                }
            }
            12 if version.has_native_operands() => CollectionCallKind::BorrowedCursor {
                fields: std::mem::take(&mut self.selectors),
                item: self.item.take().ok_or("missing namespace borrowed cursor item slot")?,
            },
            13..=15 if version.has_selected_effects() => {
                let mut selected = restore_collection_method(
                    tag,
                    self.method.take().ok_or("missing namespace collection method")?,
                    std::mem::take(&mut self.selectors),
                    std::mem::take(&mut self.inputs),
                    std::mem::take(&mut self.projected),
                    self.item.take(),
                    false,
                )?;
                if (tag == 13 && version.has_projected_vector_methods()
                    || version.has_indexed_hashed_receivers() && selected.method.reads_indexed_hashed_receiver()
                    || version.has_writable_indexed_hashed_receivers()
                        && selected.method.mutates_indexed_hashed_receiver())
                    && let Some(path) = self.payload.take()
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
            _ => return Err("unknown namespace list operation".into()),
        })
    }

    /// Restore checked reads, cursors and sequence operations.
    fn sequence_call(&mut self, tag: usize, version: NominalFrameVersion) -> Result<CollectionCallKind, String> {
        Ok(match tag {
            16 | 19 | 55
                if version.has_sequence_reads()
                    && (tag == 16
                        || tag == 19 && version.has_source_boundaries()
                        || tag == 55 && version.has_match_indexes()) =>
            {
                let [entry] = std::mem::take(&mut self.inputs)
                    .try_into()
                    .map_err(|_| "invalid collection index read arity")?;
                let (index, extra) = restore_text_inputs(entry)?;
                if extra.is_some() {
                    return Err("unexpected second collection index input".into());
                }
                CollectionCallKind::Read {
                    fields: std::mem::take(&mut self.selectors),
                    operation: match tag {
                        19 => CheckedSequenceRead::BorrowText(index),
                        55 => CheckedSequenceRead::MatchIndex(index),
                        _ => CheckedSequenceRead::Index(index),
                    },
                }
            }
            17 if version.has_sequence_reads() => CollectionCallKind::Read {
                fields: std::mem::take(&mut self.selectors),
                operation: CheckedSequenceRead::Slice,
            },
            67 if version.has_sliced_index_reads() => CollectionCallKind::Read {
                fields: std::mem::take(&mut self.selectors),
                operation: CheckedSequenceRead::IndexAfterSlice,
            },
            18 if version.has_sequence_reads() => {
                let [entry] = std::mem::take(&mut self.inputs)
                    .try_into()
                    .map_err(|_| "invalid collection concatenation arity")?;
                let (left, right) = restore_text_inputs(entry)?;
                CollectionCallKind::Concatenate {
                    inputs: [left, right.ok_or("missing namespace right concatenation input")?],
                }
            }
            20..=23 if version.has_operand_reads() => {
                let fallback = if tag % 2 == 1 {
                    let [entry] = std::mem::take(&mut self.inputs)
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
                    let operand = self.payload.take();
                    if operand.as_ref().is_some_and(|operand| operand.parameter != 0) {
                        return Err("namespace carrier read must select its sole default".into());
                    }
                    operand
                } else {
                    None
                };
                CollectionCallKind::CarrierRead(CarrierReadFacts {
                    fields: std::mem::take(&mut self.selectors),
                    option: tag <= 21,
                    fallback,
                    fallback_operand,
                })
            }
            24..=29 if version.has_sequence_operations() => CollectionCallKind::Compare {
                right: self.item.take().ok_or("missing namespace right comparison slot")?,
                comparison: restore_comparison(tag - 24)?,
            },
            30..=31 if version.has_sequence_operations() => CollectionCallKind::SequenceBuiltin {
                fields: std::mem::take(&mut self.selectors),
                builtin: if tag == 30 {
                    CheckedSequenceBuiltin::Sorted
                } else {
                    CheckedSequenceBuiltin::Sum
                },
            },
            32 if version.has_sequence_operations() => CollectionCallKind::FrozenSnapshot,
            33..=34 if version.has_projected_reads() => {
                let [entry] = std::mem::take(&mut self.inputs)
                    .try_into()
                    .map_err(|_| "invalid indexed alias arity")?;
                let (key, extra) = restore_text_inputs(entry)?;
                if extra.is_some() {
                    return Err("unexpected second indexed alias input".into());
                }
                CollectionCallKind::Read {
                    fields: std::mem::take(&mut self.selectors),
                    operation: CheckedSequenceRead::BorrowElement {
                        key,
                        mutable: tag == 34,
                    },
                }
            }
            _ => return Err("unknown namespace list operation".into()),
        })
    }

    /// Restore typed carrier writes, literals and aggregate sources.
    fn aggregate_call(
        &mut self,
        tag: usize,
        local: usize,
        version: NominalFrameVersion,
    ) -> Result<CollectionCallKind, String> {
        Ok(match tag {
            35..=37 if version.has_carrier_write() => {
                let payload = self.payload.take().ok_or("missing namespace carrier write payload")?;
                if payload.parameter != 0 {
                    return Err("namespace carrier write must select its sole payload".into());
                }
                CollectionCallKind::CarrierWrite {
                    fields: std::mem::take(&mut self.selectors),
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
                    && !self.entries.iter().any(|entry| {
                        matches!(
                            entry,
                            internal_models_native::namespace_nominal_records::CheckedLiteralEntry::Spread(_)
                        )
                    })
                {
                    return Err("namespace aggregate splice is missing its spread".into());
                }
                if self.entries.is_empty() {
                    return Err("namespace typed literal has no entries".into());
                }
                CollectionCallKind::SpreadLiteral {
                    fields: std::mem::take(&mut self.selectors),
                    entries: std::mem::take(&mut self.entries),
                }
            }
            39 if version.has_enumeration() => {
                let source = self.payload.take().ok_or("missing namespace enumeration operand")?;
                if source.parameter != 0 {
                    return Err("invalid namespace enumeration operand".into());
                }
                CollectionCallKind::Enumerate { source }
            }
            40..=41 if version.has_indexed_fields() => {
                let source = self.payload.take().ok_or("missing namespace indexed field value")?;
                if source.parameter != 0 || !matches!(source.access, CheckedOperandAccess::IndexedField { .. }) {
                    return Err("invalid namespace indexed field value".into());
                }
                CollectionCallKind::IndexedFieldValue {
                    source,
                    returned: tag == 41,
                }
            }
            42..=47 if version.has_projected_comparisons() => CollectionCallKind::ProjectedCompare {
                right: self.item.take().ok_or("missing namespace right comparison slot")?,
                comparison: restore_comparison(tag - 42)?,
                fields: self
                    .comparison_fields
                    .take()
                    .ok_or("missing namespace comparison operand projections")?,
            },
            48..=49 if version.has_scalar_selections() => CollectionCallKind::SequenceBuiltin {
                fields: std::mem::take(&mut self.selectors),
                builtin: if tag == 48 {
                    CheckedSequenceBuiltin::Minimum
                } else {
                    CheckedSequenceBuiltin::Maximum
                },
            },
            50 if version.has_static_collection_reads() => {
                if self.payload.as_ref().is_some_and(|payload| payload.parameter != 0) {
                    return Err("invalid namespace list repeat operand".into());
                }
                CollectionCallKind::Repeat(self.payload.take())
            }
            51 if version.has_aggregate_operands() => {
                CollectionCallKind::TupleOperand(self.payload.take().ok_or("missing namespace tuple operand")?)
            }
            52 if version.has_aggregate_operands() => {
                let input = self.payload.take().ok_or("missing namespace byte slice source")?;
                if input.parameter != 0 {
                    return Err("invalid namespace byte slice source".into());
                }
                CollectionCallKind::BytesAsSlice(input)
            }
            53 if version.has_aggregate_operands() => {
                let input = self.payload.take().ok_or("missing namespace projected return source")?;
                let same_local = matches!(input.value, CheckedTextInput::Local { slot, .. } if slot == local);
                let literal = local == 0 && matches!(input.access, CheckedOperandAccess::BytesLiteral { .. });
                if input.parameter != 0 || !(same_local || literal) {
                    return Err("invalid namespace projected return source".into());
                }
                CollectionCallKind::ProjectedReturn(input)
            }
            _ => return Err("unknown namespace list operation".into()),
        })
    }

    /// Restore checked projected operands, comparisons and nested assignments.
    fn indexed_call(
        &mut self,
        tag: usize,
        local: usize,
        version: NominalFrameVersion,
    ) -> Result<CollectionCallKind, String> {
        Ok(match tag {
            57..=62 if version.has_indexed_value_operands() => {
                let operands: [NativeOperandFacts; 2] = std::mem::take(&mut self.projected)
                    .try_into()
                    .map_err(|_| "invalid namespace indexed comparison arity")?;
                let is_element = |access| {
                    matches!(access, CheckedOperandAccess::Index { .. } | CheckedOperandAccess::Slice)
                        && version.has_element_comparisons()
                };
                let is_indexed =
                    |access| matches!(access, CheckedOperandAccess::IndexedField { .. }) || is_element(access);
                if !operands.iter().enumerate().all(|(ordinal, operand)| {
                    operand.parameter == ordinal
                        && match operand.value {
                            CheckedTextInput::Local { .. } => {
                                operand.access == CheckedOperandAccess::Direct || is_indexed(operand.access)
                            }
                            CheckedTextInput::Literal | CheckedTextInput::Frozen => {
                                operand.access == CheckedOperandAccess::Direct && operand.fields.is_empty()
                            }
                            CheckedTextInput::Other | CheckedTextInput::Static => false,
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
                let input = self.payload.take().ok_or("missing namespace indexed value operand")?;
                let sliced_entry = input.access == CheckedOperandAccess::Slice && !input.indexed_field.is_empty();
                if !(matches!(input.access, CheckedOperandAccess::IndexedField { .. }) || sliced_entry)
                    || input.parameter != 0
                {
                    return Err("invalid namespace indexed value operand".into());
                }
                CollectionCallKind::IndexedOperand(input)
            }
            63 if version.has_indexed_matches() => {
                let input = self.payload.take().ok_or("missing namespace indexed match operand")?;
                if input.parameter != 0
                    || !matches!(input.access, CheckedOperandAccess::IndexedField { .. })
                    || !matches!(input.value, CheckedTextInput::Local { slot, .. } if slot == local)
                {
                    return Err("invalid namespace indexed match operand".into());
                }
                CollectionCallKind::IndexedMatch(input)
            }
            64 if version.has_nested_assignments() => {
                let operands = std::mem::take(&mut self.projected);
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
                let source = self
                    .payload
                    .take()
                    .ok_or("namespace projected cursor has no source path")?;
                let admitted = match source.access {
                    CheckedOperandAccess::IndexedField { borrowed: true } => true,
                    CheckedOperandAccess::Slice => !writable,
                    CheckedOperandAccess::Direct => writable && version.has_storage_places(),
                    _ => false,
                };
                if source.parameter != 0
                    || !matches!(source.value, CheckedTextInput::Local { slot, clone: false } if slot == local)
                    || !admitted
                {
                    return Err("invalid namespace projected cursor source".into());
                }
                CollectionCallKind::ProjectedCursor {
                    source,
                    item: self.item.take().ok_or("namespace projected cursor has no item slot")?,
                    writable,
                }
            }
            _ => return Err("unknown namespace list operation".into()),
        })
    }

    /// Restore indexed methods and generator constructor facts.
    fn generator_call(&mut self, tag: usize, version: NominalFrameVersion) -> Result<CollectionCallKind, String> {
        Ok(match tag {
            54 if version.has_indexed_methods() => CollectionCallKind::Method(restore_collection_method(
                13,
                self.method
                    .take()
                    .ok_or("missing namespace indexed collection method")?,
                std::mem::take(&mut self.selectors),
                std::mem::take(&mut self.inputs),
                std::mem::take(&mut self.projected),
                self.item.take(),
                true,
            )?),
            68 if version.has_frozen_observations() => CollectionCallKind::FrozenGenerator(
                self.frozen_generator
                    .take()
                    .ok_or("missing checked frozen generator facts")?,
            ),
            69 | 70 if version.has_list_generator_calls() => CollectionCallKind::ListGenerator {
                fields: std::mem::take(&mut self.selectors),
                may_move: tag == 70,
            },
            71..=73 if version.has_generator_operations() => generator_operations::restore(
                tag,
                self.generator.take().ok_or("missing checked generator operation")?,
                version,
            )?,
            _ => return Err("unknown namespace list operation".into()),
        })
    }

    /// Refuse a populated input that the selected operation did not consume.
    fn require_consumed(self) -> Result<(), String> {
        if self.race.is_some() {
            return Err("unexpected namespace race selection".into());
        }
        if self.frozen_generator.is_some() {
            return Err("unexpected namespace frozen generator source".into());
        }
        if self.generator.is_some_and(|field| !matches!(field, Cell::None)) {
            return Err("unexpected namespace generator operation".into());
        }
        if self.comparison_fields.is_some() {
            return Err("unexpected namespace comparison operand projections".into());
        }
        if !self.selectors.is_empty() {
            return Err("unexpected namespace list field selections".into());
        }
        if self.item.is_some() {
            return Err("unexpected namespace cursor item slot".into());
        }
        if !self.inputs.is_empty() {
            return Err("unexpected indexed collection write inputs".into());
        }
        if !self.projected.is_empty() {
            return Err("unexpected namespace projected collection inputs".into());
        }
        if !self.entries.is_empty() {
            return Err("unexpected namespace aggregate spread entries".into());
        }
        if self.payload.is_some() {
            return Err("unexpected namespace carrier write payload".into());
        }
        if self.method.is_some() {
            return Err("unexpected namespace collection method selector".into());
        }
        Ok(())
    }
}

/// Retain the two ordered callback inputs and the race's checked lexical position.
fn restore_race(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<internal_models_native::namespace_nominal_records::CheckedRace, String> {
    use internal_models_native::namespace_nominal_records::{CheckedRace, CheckedRaceArm};

    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace race fields".into());
    };
    let [left, right, statement, Cell::List(branches)]: [_; 4] =
        fields.try_into().map_err(|_| "invalid namespace race field count")?
    else {
        return Err("invalid namespace race branches".into());
    };
    let arm = |value| {
        let Cell::Tuple(fields) = value else {
            return Err("invalid namespace race arm".into());
        };
        let [future, binding]: [_; 2] = fields.try_into().map_err(|_| "invalid namespace race arm fields")?;
        Ok::<_, String>(CheckedRaceArm {
            future: usize::restore(future)?,
            binding: usize::restore(binding)?,
        })
    };
    let arms = [arm(left)?, arm(right)?];
    if arms[0].future == arms[1].future || arms[0].binding == arms[1].binding {
        return Err("namespace race requires independent arm storage".into());
    }
    Ok(CheckedRace {
        arms,
        statement: usize::restore(statement)?,
        branches: branches
            .into_iter()
            .map(|row| super::super::closure_sites::restore_closure_branch(row, version))
            .collect::<Result<_, _>>()?,
    })
}

/// Check the legacy text slot only after admitting the operation's versioned payload.
fn validate_text_literal(kind: &CollectionCallKind, text_literal: Option<usize>) -> Result<(), String> {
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
            | CollectionCallKind::ContainsOperand { .. }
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
    Ok(())
}
