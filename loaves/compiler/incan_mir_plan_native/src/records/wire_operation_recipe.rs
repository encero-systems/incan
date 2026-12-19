//! Translate one bounded recipe root using the declaration's existing nominal placement.

use internal_models_native::namespace_nominal_records::CheckedComparison;
use internal_models_native::namespace_operation_sites::{
    LexicalComponent, LexicalSite, OperationAddress, OperationInput, SiteOrdinal,
};

use crate::nominal::NominalRemap;
use crate::positions::WirePositions;
use crate::wire::{
    Wire, alternative, boolean_value, list, optional, read_list, read_optional, required, text, tuple_items, unit,
    unsigned_value, wire_fields, wire_variant,
};
use crate::{Callee, CalleeKind, ExternalFunction, ForeignFunction, PlanType};

use super::body::{restore_projection, restore_type, restore_types, store_projection, store_type};
use super::function::{restore_target, store_binding, store_target};
use super::layout::{read_source_span, wire_source_span};
use super::operation_recipe::{
    BorrowedOperationFrame, CallOperation, ClosureOperation, CollectionOperation, ComparisonInstruction,
    ComparisonOperation, DynamicReceiver, FormatOperation, GuardedArgument, GuardedComparisonBody,
    GuardedComparisonRecipe, HashAction, MembershipOperation, MembershipView, OperandAccess, OperandSource,
    OperationEffect, OperationFrameOrigin, OperationFrameSelector, OperationOperand, OperationRecipe, OperationRefusal,
    OperationResult, OperationRoute, RaceOperation, RecipePart, ScalarCellOperation,
};
use super::wire_body_records::{read_stored_projection, read_stored_type, wire_stored_projection, wire_stored_type};
use super::wire_function_records::{StoredTarget, read_stored_target, wire_stored_target};

/// Keep all operand and target positions relative to the same admitted declaration as its recipe.
pub(super) struct RecipePlacement<'a> {
    pub(super) remap: &'a mut NominalRemap,
    pub(super) externals: &'a [ExternalFunction],
    pub(super) positions: WirePositions,
}

impl RecipePlacement<'_> {
    /// Encode the accompanying declaration's already positioned Plan type.
    fn write_type(&mut self, ty: &PlanType) -> Result<Wire, String> {
        wire_stored_type(&store_type(ty, self.remap)?)
    }

    /// Restore the type through the same placement used by the target.
    fn read_type(&mut self, value: &Wire) -> Result<PlanType, String> {
        restore_type(&read_stored_type(value, &self.positions)?, self.remap)
    }

    /// Retrieve the exact declaration-bound external rather than searching by a canonical alias.
    fn external(&self, position: usize) -> Result<&ExternalFunction, String> {
        self.externals
            .get(position)
            .ok_or_else(|| "native operation effect names an absent external signature".into())
    }

    /// Emit one root entry with its original pending position and all its lexical positions.
    pub(super) fn write_frame(&mut self, frame: &BorrowedOperationFrame<'_>) -> Result<Wire, String> {
        Ok(Wire::Record(vec![
            required(b"owner_", write_owner(frame.selector)),
            required(b"part__", write_part(0, true)),
            required(b"sites_", list(&frame.table.sites, write_site)?),
            required(
                b"effect",
                list(&frame.table.effects, |effect| self.write_effect(effect, None))?,
            ),
            required(
                b"ops___",
                list(&frame.table.operations, |operation| self.write_operation(operation))?,
            ),
        ]))
    }

    /// Admit a positioned root part. Complete frame validation waits for the final shared-table part.
    pub(super) fn read_part(&mut self, row: &Wire) -> Result<RecipePart, String> {
        let [effects, operations, selector, part, sites] = wire_fields(row, 5)? else {
            return Err("invalid native recipe frame fields".into());
        };
        let [pending, source, origin] = tuple_items(&selector.value, 3)? else {
            return Err("invalid native recipe owner".into());
        };
        let [sequence, last] = tuple_items(&part.value, 2)? else {
            return Err("invalid native recipe continuation".into());
        };
        Ok(RecipePart {
            selector: OperationFrameSelector {
                pending: read_ordinal(pending)?,
                source: read_ordinal(source)?,
                origin: read_origin(origin)?,
            },
            sequence: read_ordinal(sequence)?,
            last: boolean_value(last)?,
            sites: read_list(&sites.value, read_site)?,
            effects: read_list(&effects.value, |effect| self.read_effect(effect))?,
            operations: read_list(&operations.value, |operation| self.read_operation(operation))?,
        })
    }

    /// Reuse Plan target and span bytes and carry the admitted slot for exact runtime bindings.
    pub(super) fn write_effect(&mut self, effect: &OperationEffect, bound: Option<usize>) -> Result<Wire, String> {
        Ok(match effect {
            OperationEffect::Target {
                callee:
                    Callee {
                        kind: CalleeKind::Foreign(target),
                        span,
                    },
                external: None,
                declaration,
            } => alternative(
                b"frgn__",
                vec![
                    self.write_foreign(target)?,
                    wire_source_span(span)?,
                    write_optional_ordinal(*declaration)?,
                ],
            ),
            OperationEffect::Target {
                callee,
                external,
                declaration,
            } => {
                if matches!(callee.kind, CalleeKind::Value(_)) {
                    return Err("native recipe cannot retain an executable value target".into());
                }
                let external = external.or(bound);
                if let Some(position) = external {
                    let signature = self.external(position)?;
                    if !matches!(&callee.kind, CalleeKind::External(path) if path == &signature.path && signature.type_arguments.is_empty())
                        && !matches!(&callee.kind, CalleeKind::Instantiated(path, types) if path == &signature.path && types == &signature.type_arguments)
                    {
                        return Err("native recipe target disagrees with its external signature".into());
                    }
                }
                alternative(
                    b"target",
                    vec![
                        wire_stored_target(&store_target(&callee.kind, self.remap)?)?,
                        wire_source_span(&callee.span)?,
                        write_optional_ordinal(external)?,
                        write_optional_ordinal(*declaration)?,
                    ],
                )
            }
            OperationEffect::Helper { position, evaluator } => alternative(
                b"helper",
                vec![
                    ordinal(*position),
                    write_optional_ordinal(evaluator.map(|site| site.0))?,
                ],
            ),
            OperationEffect::Instance(position) => indexed(b"instnc", *position),
        })
    }

    /// Locate the selected alias in the existing placed index without converting an unbound target.
    pub(super) fn bound_external<'a>(
        &self,
        effect: &OperationEffect,
        positions: &impl Fn(&str) -> &'a [usize],
    ) -> Option<usize> {
        let OperationEffect::Target {
            callee, external: None, ..
        } = effect
        else {
            return None;
        };
        let (path, types) = match &callee.kind {
            CalleeKind::External(path) => (path, &[][..]),
            CalleeKind::Instantiated(path, types) => (path, types.as_slice()),
            _ => return None,
        };
        positions(path).iter().copied().find(|&position| {
            self.externals
                .get(position)
                .is_some_and(|signature| signature.path == *path && signature.type_arguments == types)
        })
    }

    /// Restore the stored target against the same nominal placement and preserve a bound signature's exact path.
    fn read_effect(&mut self, value: &Wire) -> Result<OperationEffect, String> {
        match wire_variant(value)? {
            (b"target", [declaration, target, span, external]) => {
                let target = read_stored_target(&target.value, &self.positions)?;
                let external = read_optional_ordinal(&external.value)?;
                let kind = if let Some(position) = external {
                    self.read_bound_target(&target, position)?
                } else {
                    if matches!(target, StoredTarget::Value(_)) {
                        return Err("native recipe contains an executable value target".into());
                    }
                    restore_target(&target, self.remap)?
                };
                Ok(OperationEffect::Target {
                    callee: Callee {
                        kind,
                        span: read_source_span(&span.value, &self.positions)?,
                    },
                    external,
                    declaration: read_optional_ordinal(&declaration.value)?,
                })
            }
            (b"frgn__", [target, span, declaration]) => Ok(OperationEffect::Target {
                callee: Callee {
                    kind: CalleeKind::Foreign(self.read_foreign(&target.value)?),
                    span: read_source_span(&span.value, &self.positions)?,
                },
                external: None,
                declaration: read_optional_ordinal(&declaration.value)?,
            }),
            (b"helper", [position, evaluator]) => Ok(OperationEffect::Helper {
                position: read_ordinal(&position.value)?,
                evaluator: read_optional_ordinal(&evaluator.value)?.map(SiteOrdinal),
            }),
            (b"instnc", [position]) => Ok(OperationEffect::Instance(read_ordinal(&position.value)?)),
            _ => Err("invalid native recipe effect".into()),
        }
    }

    /// Store the exact checked C linkage and native signature without carrying a source call target.
    fn write_foreign(&mut self, target: &ForeignFunction) -> Result<Wire, String> {
        Ok(Wire::Tuple(vec![
            Wire::Text(target.name.clone()),
            Wire::Text(target.symbol.clone()),
            Wire::Text(target.library.clone()),
            Wire::Text(target.clove.clone()),
            Wire::Text(target.configuration.clone()),
            Wire::Boolean(target.framework),
            list(&target.parameters, |ty| self.write_type(ty))?,
            self.write_type(&target.return_type)?,
        ]))
    }

    /// Restore the selected linkage and place its types in this frame's native declaration.
    fn read_foreign(&mut self, value: &Wire) -> Result<ForeignFunction, String> {
        let [
            name,
            symbol,
            library,
            clove,
            configuration,
            framework,
            parameters,
            result,
        ] = tuple_items(value, 8)?
        else {
            return Err("invalid checked foreign effect".into());
        };
        Ok(ForeignFunction {
            name: text(name)?,
            symbol: text(symbol)?,
            library: text(library)?,
            clove: text(clove)?,
            configuration: text(configuration)?,
            framework: boolean_value(framework)?,
            parameters: read_list(parameters, |ty| self.read_type(ty))?,
            return_type: self.read_type(result)?,
        })
    }

    /// Check the wire identity and types against its declared slot before returning that declaration's exact alias.
    fn read_bound_target(&mut self, target: &StoredTarget, position: usize) -> Result<CalleeKind, String> {
        let (identity, types) = match target {
            StoredTarget::External(identity) => (identity, None),
            StoredTarget::Instantiated(identity, types) => (identity, Some(restore_types(types, self.remap)?)),
            _ => return Err("native recipe external signature names a non-external target".into()),
        };
        let signature = self.external(position)?;
        if *identity != store_binding(&signature.path)? || types.as_deref().unwrap_or(&[]) != signature.type_arguments {
            return Err("native recipe target disagrees with its external signature".into());
        }
        let path = signature.path.clone();
        Ok(match types {
            Some(types) => CalleeKind::Instantiated(path, types),
            None => CalleeKind::External(path),
        })
    }

    /// Store the addressed operation with typed instructions rather than checked or native executable operands.
    pub(super) fn write_operation(&mut self, operation: &OperationRecipe) -> Result<Wire, String> {
        let (input, index) = operation.address.input.wire_case();
        let result = match &operation.result {
            OperationResult::None => unit(b"none__"),
            OperationResult::Local(position) => indexed(b"local_", *position),
            OperationResult::Temporary(ty) => alternative(b"temp__", vec![self.write_type(ty)?]),
        };
        Ok(Wire::Record(vec![
            required(
                b"addr__",
                Wire::Tuple(vec![ordinal(operation.address.site.0), write_position(input, index)]),
            ),
            required(b"route_", self.write_route(&operation.route)?),
            required(
                b"inputs",
                list(&operation.operands, |operand| self.write_operand(operand))?,
            ),
            required(b"result", result),
        ]))
    }

    /// Restore an operation without resolving or materializing its executable inputs.
    fn read_operation(&mut self, value: &Wire) -> Result<OperationRecipe, String> {
        let [address, operands, result, route] = wire_fields(value, 4)? else {
            return Err("invalid native recipe operation".into());
        };
        let [site, input] = tuple_items(&address.value, 2)? else {
            return Err("invalid native recipe address".into());
        };
        let (tag, index) = read_position(input)?;
        let input = OperationInput::from_wire_case(&tag, index)?;
        let result = match wire_variant(&result.value)? {
            (b"none__", []) => OperationResult::None,
            (b"local_", [position]) => OperationResult::Local(read_ordinal(&position.value)?),
            (b"temp__", [ty]) => OperationResult::Temporary(self.read_type(&ty.value)?),
            _ => return Err("invalid native recipe result".into()),
        };
        Ok(OperationRecipe {
            address: OperationAddress {
                site: SiteOrdinal(read_ordinal(site)?),
                input,
            },
            route: self.read_route(&route.value)?,
            operands: read_list(&operands.value, |operand| self.read_operand(operand))?,
            result,
        })
    }

    /// Store exact operand origins and selected access independently of the temporary that will hold them.
    fn write_operand(&mut self, operand: &OperationOperand) -> Result<Wire, String> {
        let source = match operand.source {
            OperandSource::Written(position) => indexed(b"writtn", position),
            OperandSource::Receiver => unit(b"recv__"),
            OperandSource::Local(position) => indexed(b"local_", position),
            OperandSource::Default(position) => indexed(b"deflt_", position),
            OperandSource::PriorResult(position) => indexed(b"prior_", position),
        };
        let access = match operand.access {
            OperandAccess::Move => b"move__",
            OperandAccess::Copy => b"copy__",
            OperandAccess::Shared => b"share_",
            OperandAccess::Exclusive => b"exclus",
            OperandAccess::Materialize => b"materl",
            OperandAccess::OwnedInput => b"owninp",
            OperandAccess::InferredShared => b"infsrd",
            OperandAccess::Omitted => b"omit__",
        };
        Ok(Wire::Tuple(vec![
            source,
            unit(access),
            optional(&operand.ty, |ty| self.write_type(ty))?,
        ]))
    }

    /// Restore operand preparation without opening the checked statements that supply the values.
    fn read_operand(&mut self, value: &Wire) -> Result<OperationOperand, String> {
        let [source, access, ty] = tuple_items(value, 3)? else {
            return Err("invalid native recipe operand".into());
        };
        let source = match wire_variant(source)? {
            (b"writtn", [position]) => OperandSource::Written(read_ordinal(&position.value)?),
            (b"recv__", []) => OperandSource::Receiver,
            (b"local_", [position]) => OperandSource::Local(read_ordinal(&position.value)?),
            (b"deflt_", [position]) => OperandSource::Default(read_ordinal(&position.value)?),
            (b"prior_", [position]) => OperandSource::PriorResult(read_ordinal(&position.value)?),
            _ => return Err("invalid native recipe operand source".into()),
        };
        let access = match wire_variant(access)? {
            (b"move__", []) => OperandAccess::Move,
            (b"copy__", []) => OperandAccess::Copy,
            (b"share_", []) => OperandAccess::Shared,
            (b"exclus", []) => OperandAccess::Exclusive,
            (b"materl", []) => OperandAccess::Materialize,
            (b"owninp", []) => OperandAccess::OwnedInput,
            (b"infsrd", []) => OperandAccess::InferredShared,
            (b"omit__", []) => OperandAccess::Omitted,
            _ => return Err("invalid native recipe operand access".into()),
        };
        Ok(OperationOperand {
            source,
            access,
            ty: read_optional(ty, |value| self.read_type(&value[0]))?,
        })
    }

    /// Write the route's owned selections using effect references wherever a declaration already names its type.
    fn write_route(&mut self, route: &OperationRoute) -> Result<Wire, String> {
        Ok(match route {
            OperationRoute::Race(race) => alternative(
                b"race__",
                vec![
                    ordinal_pair(race.bindings),
                    ordinal_pair(race.callbacks),
                    ordinal(race.constructor),
                ],
            ),
            OperationRoute::Closure(closure) => alternative(
                b"bindcl",
                vec![
                    ordinal(closure.evaluator),
                    write_optional_ordinal(closure.constructor)?,
                    Wire::Boolean(closure.pointer),
                ],
            ),
            OperationRoute::Compare(comparison) => alternative(
                b"compar",
                vec![
                    ordinal(comparison_code(comparison.operator)),
                    self.write_comparison(&comparison.instruction)?,
                ],
            ),
            OperationRoute::Collection(collection) => {
                let mut fields = vec![
                    self.write_type(&collection.receiver)?,
                    write_optional_ordinal(collection.effect)?,
                ];
                match collection.hash_action {
                    Some(action) => {
                        fields.push(unit(match action {
                            HashAction::Read => b"read__",
                            HashAction::Optional => b"option",
                            HashAction::Clear => b"clear_",
                            HashAction::Insert => b"insert",
                        }));
                        alternative(b"hashcl", fields)
                    }
                    None => alternative(b"collct", fields),
                }
            }
            OperationRoute::Membership(membership) => alternative(
                b"member",
                vec![
                    self.write_type(&membership.receiver)?,
                    ordinal(membership.predicate),
                    optional(&membership.view, |view| {
                        Ok(Wire::Tuple(vec![ordinal(view.effect), self.write_type(&view.input)?]))
                    })?,
                ],
            ),
            OperationRoute::ScalarRead(cell) | OperationRoute::ScalarWrite(cell) => alternative(
                if matches!(route, OperationRoute::ScalarRead(_)) {
                    b"stread"
                } else {
                    b"stwrit"
                },
                vec![
                    ordinal(cell.slot),
                    ordinal(cell.target),
                    Wire::Boolean(cell.initialize),
                    Wire::Boolean(cell.literal),
                    write_optional_ordinal(cell.helper)?,
                ],
            ),
            OperationRoute::Call(CallOperation::Declared(effect)) => indexed(b"decl__", *effect),
            OperationRoute::Call(CallOperation::ForwardPointer { evaluator, constructor }) => {
                alternative(b"argptr", vec![ordinal_pair([*evaluator, *constructor])])
            }
            OperationRoute::Call(CallOperation::Dynamic {
                callee,
                signature,
                receiver,
            }) => alternative(
                b"dyn___",
                vec![
                    ordinal(*callee),
                    list(signature, |ty| self.write_type(ty))?,
                    unit(match receiver {
                        DynamicReceiver::Value => b"value_",
                        DynamicReceiver::OwnedClosure => b"owned_",
                        DynamicReceiver::BorrowingClosure => b"borrow",
                        DynamicReceiver::ExclusiveClosure => b"exclus",
                    }),
                ],
            ),
            OperationRoute::Format(FormatOperation::Text) => unit(b"fmtlit"),
            OperationRoute::Format(FormatOperation::Scalar { debug }) => {
                alternative(b"fmtscl", vec![Wire::Boolean(*debug)])
            }
            OperationRoute::Format(FormatOperation::Native(effect)) => indexed(b"fmtnat", *effect),
            OperationRoute::Inline => unit(b"inline"),
            OperationRoute::Refusal(OperationRefusal::Destination) => unit(b"refdst"),
            OperationRoute::Refusal(OperationRefusal::Operand(position)) => indexed(b"refopr", *position),
        })
    }

    /// Decode only the payload dictated by this native route, leaving effect-reference validation to the frame.
    fn read_route(&mut self, value: &Wire) -> Result<OperationRoute, String> {
        Ok(match wire_variant(value)? {
            (b"race__", [bindings, callbacks, constructor]) => OperationRoute::Race(RaceOperation {
                bindings: read_ordinal_pair(&bindings.value)?,
                callbacks: read_ordinal_pair(&callbacks.value)?,
                constructor: read_ordinal(&constructor.value)?,
            }),
            (b"bindcl", [evaluator, constructor, pointer]) => OperationRoute::Closure(ClosureOperation {
                evaluator: read_ordinal(&evaluator.value)?,
                constructor: read_optional_ordinal(&constructor.value)?,
                pointer: boolean_value(&pointer.value)?,
            }),
            (b"compar", [operator, instruction]) => OperationRoute::Compare(ComparisonOperation {
                operator: read_comparison_code(&operator.value)?,
                instruction: self.read_comparison(&instruction.value)?,
            }),
            (b"collct", [receiver, effect]) => OperationRoute::Collection(CollectionOperation {
                receiver: self.read_type(&receiver.value)?,
                effect: read_optional_ordinal(&effect.value)?,
                hash_action: None,
            }),
            (b"hashcl", [receiver, effect, action]) => OperationRoute::Collection(CollectionOperation {
                receiver: self.read_type(&receiver.value)?,
                effect: read_optional_ordinal(&effect.value)?,
                hash_action: Some(match wire_variant(&action.value)? {
                    (b"read__", []) => HashAction::Read,
                    (b"option", []) => HashAction::Optional,
                    (b"clear_", []) => HashAction::Clear,
                    (b"insert", []) => HashAction::Insert,
                    _ => return Err("invalid closed hashed collection action".into()),
                }),
            }),
            (b"member", [receiver, predicate, view]) => OperationRoute::Membership(MembershipOperation {
                receiver: self.read_type(&receiver.value)?,
                predicate: read_ordinal(&predicate.value)?,
                view: read_optional(&view.value, |values| {
                    let [value] = values else {
                        return Err("invalid membership view".into());
                    };
                    let [effect, input] = tuple_items(value, 2)? else {
                        return Err("invalid membership view fields".into());
                    };
                    Ok(MembershipView {
                        effect: read_ordinal(effect)?,
                        input: self.read_type(input)?,
                    })
                })?,
            }),
            (tag @ (b"stread" | b"stwrit"), [helper, literal, slot, target, initialize]) => {
                let cell = ScalarCellOperation {
                    slot: read_ordinal(&slot.value)?,
                    target: read_ordinal(&target.value)?,
                    initialize: boolean_value(&initialize.value)?,
                    literal: boolean_value(&literal.value)?,
                    helper: read_optional_ordinal(&helper.value)?,
                };
                if tag == b"stread" {
                    OperationRoute::ScalarRead(cell)
                } else {
                    OperationRoute::ScalarWrite(cell)
                }
            }
            (b"decl__", [target]) => OperationRoute::Call(CallOperation::Declared(read_ordinal(&target.value)?)),
            (b"argptr", [helpers]) => {
                let [evaluator, constructor] = read_ordinal_pair(&helpers.value)?;
                OperationRoute::Call(CallOperation::ForwardPointer { evaluator, constructor })
            }
            (b"dyn___", [callee, signature, receiver]) => OperationRoute::Call(CallOperation::Dynamic {
                callee: read_ordinal(&callee.value)?,
                signature: read_list(&signature.value, |ty| self.read_type(ty))?,
                receiver: match wire_variant(&receiver.value)? {
                    (b"value_", []) => DynamicReceiver::Value,
                    (b"owned_", []) => DynamicReceiver::OwnedClosure,
                    (b"borrow", []) => DynamicReceiver::BorrowingClosure,
                    (b"exclus", []) => DynamicReceiver::ExclusiveClosure,
                    _ => return Err("invalid closed callable receiver route".into()),
                },
            }),
            (b"fmtlit", []) => OperationRoute::Format(FormatOperation::Text),
            (b"fmtscl", [debug]) => OperationRoute::Format(FormatOperation::Scalar {
                debug: boolean_value(&debug.value)?,
            }),
            (b"fmtnat", [effect]) => OperationRoute::Format(FormatOperation::Native(read_ordinal(&effect.value)?)),
            (b"inline", []) => OperationRoute::Inline,
            (b"refdst", []) => OperationRoute::Refusal(OperationRefusal::Destination),
            (b"refopr", [operand]) => OperationRoute::Refusal(OperationRefusal::Operand(read_ordinal(&operand.value)?)),
            _ => return Err("invalid native recipe route".into()),
        })
    }
    /// Encode the chosen guard, helper, and already closed projection in the declaration's placement.
    fn write_comparison(&mut self, value: &ComparisonInstruction) -> Result<Wire, String> {
        Ok(match value {
            ComparisonInstruction::Inline => unit(b"inline"),
            ComparisonInstruction::Native(effect) => indexed(b"native", *effect),
            ComparisonInstruction::Guarded(recipe) => alternative(
                b"guard_",
                vec![Wire::Tuple(vec![
                    ordinal(recipe.effect),
                    ordinal(recipe.helper),
                    ordinal(recipe.slot),
                    Wire::Boolean(recipe.reversed),
                    wire_stored_projection(&store_projection(&recipe.projection, self.remap)?)?,
                    unit(match recipe.argument {
                        GuardedArgument::Text => b"text__",
                        GuardedArgument::Slice => b"slice_",
                        GuardedArgument::Collection => b"collct",
                        GuardedArgument::Nominal => b"nomnal",
                        GuardedArgument::Omitted => b"omit__",
                    }),
                    self.write_guarded_body(&recipe.body)?,
                ])],
            ),
        })
    }

    /// Restore the guard without choosing the receiver projection or operand acquisition again.
    fn read_comparison(&mut self, value: &Wire) -> Result<ComparisonInstruction, String> {
        Ok(match wire_variant(value)? {
            (b"inline", []) => ComparisonInstruction::Inline,
            (b"native", [effect]) => ComparisonInstruction::Native(read_ordinal(&effect.value)?),
            (b"guard_", [value]) => {
                let [effect, helper, slot, reversed, projection, argument, body] = tuple_items(&value.value, 7)? else {
                    return Err("invalid closed guard comparison".into());
                };
                let argument = match wire_variant(argument)? {
                    (b"text__", []) => GuardedArgument::Text,
                    (b"slice_", []) => GuardedArgument::Slice,
                    (b"collct", []) => GuardedArgument::Collection,
                    (b"nomnal", []) => GuardedArgument::Nominal,
                    (b"omit__", []) => GuardedArgument::Omitted,
                    _ => return Err("invalid native recipe guarded comparison argument".into()),
                };
                ComparisonInstruction::Guarded(GuardedComparisonRecipe {
                    effect: read_ordinal(effect)?,
                    helper: read_ordinal(helper)?,
                    slot: read_ordinal(slot)?,
                    reversed: boolean_value(reversed)?,
                    projection: restore_projection(&read_stored_projection(projection, &self.positions)?, self.remap)?,
                    argument,
                    body: self.read_guarded_body(body)?,
                })
            }
            _ => return Err("invalid native recipe comparison instruction".into()),
        })
    }

    /// Write one closed comparison instruction for the guard's already positioned operands.
    fn write_guarded_body(&mut self, body: &GuardedComparisonBody) -> Result<Wire, String> {
        Ok(match body {
            GuardedComparisonBody::Tags => unit(b"tags__"),
            GuardedComparisonBody::NoneTag => unit(b"nonetg"),
            GuardedComparisonBody::Borrowed {
                target,
                reference,
                negate,
            } => alternative(
                b"borrow",
                vec![ordinal(*target), self.write_type(reference)?, Wire::Boolean(*negate)],
            ),
            GuardedComparisonBody::Sliced {
                target,
                element,
                vectors: [left, right],
            } => alternative(
                b"slice_",
                vec![
                    ordinal(*target),
                    self.write_type(element)?,
                    Wire::Tuple(vec![
                        optional(left, |ty| self.write_type(ty))?,
                        optional(right, |ty| self.write_type(ty))?,
                    ]),
                ],
            ),
        })
    }

    /// Restore the guard's inner instruction without classifying the nominal or sequence again.
    fn read_guarded_body(&mut self, wire: &Wire) -> Result<GuardedComparisonBody, String> {
        Ok(match wire_variant(wire)? {
            (b"tags__", []) => GuardedComparisonBody::Tags,
            (b"nonetg", []) => GuardedComparisonBody::NoneTag,
            (b"borrow", [target, reference, negate]) => GuardedComparisonBody::Borrowed {
                target: read_ordinal(&target.value)?,
                reference: self.read_type(&reference.value)?,
                negate: boolean_value(&negate.value)?,
            },
            (b"slice_", [target, element, vectors]) => {
                let [left, right] = tuple_items(&vectors.value, 2)? else {
                    return Err("invalid closed guard slice input count".into());
                };
                GuardedComparisonBody::Sliced {
                    target: read_ordinal(&target.value)?,
                    element: self.read_type(&element.value)?,
                    vectors: [
                        read_optional(left, |ty| self.read_type(&ty[0]))?,
                        read_optional(right, |ty| self.read_type(&ty[0]))?,
                    ],
                }
            }
            _ => return Err("invalid native recipe guarded comparison body".into()),
        })
    }
}

/// Keep the same pending frame and source role on every continuation.
pub(super) fn write_owner(owner: OperationFrameSelector) -> Wire {
    Wire::Tuple(vec![
        ordinal(owner.pending),
        ordinal(owner.source),
        write_origin(owner.origin),
    ])
}

/// Carry the continuation sequence and frame completion independently of lexical table indices.
pub(super) fn write_part(sequence: usize, last: bool) -> Wire {
    Wire::Tuple(vec![ordinal(sequence), Wire::Boolean(last)])
}

/// Preserve the checked lexical edge with the same variant IDs as the checked directory.
pub(super) fn write_site(site: &LexicalSite) -> Result<Wire, String> {
    let (tag, index) = site.component.wire_case();
    Ok(Wire::Tuple(vec![
        write_optional_ordinal(site.parent.map(|site| site.0))?,
        write_position(tag, index),
    ]))
}

/// Read a lexical edge before validating its parent in the decoded frame.
fn read_site(value: &Wire) -> Result<LexicalSite, String> {
    let [parent, component] = tuple_items(value, 2)? else {
        return Err("invalid native recipe lexical site".into());
    };
    let (tag, index) = read_position(component)?;
    Ok(LexicalSite {
        parent: read_optional_ordinal(parent)?.map(SiteOrdinal),
        component: LexicalComponent::from_wire_case(&tag, index)?,
    })
}

/// Select the stable identity-addressed field used by the checked position codec.
fn write_position(tag: &[u8; 6], index: Option<usize>) -> Wire {
    Wire::Enum(
        tag.to_vec(),
        index.map_or_else(Vec::new, |index| vec![required(b"index_", ordinal(index))]),
    )
}

/// Enforce the shape of the shared position alternative before passing it to its owning vocabulary.
fn read_position(value: &Wire) -> Result<([u8; 6], Option<usize>), String> {
    let (tag, fields) = wire_variant(value)?;
    let index = match fields {
        [] => None,
        [field] if field.identity == b"index_" => Some(read_ordinal(&field.value)?),
        _ => return Err("invalid native recipe position fields".into()),
    };
    Ok((
        tag.try_into().map_err(|_| "invalid native recipe position selector")?,
        index,
    ))
}

/// Select the checked frame role without confusing independently addressed initializer producers.
fn write_origin(value: OperationFrameOrigin) -> Wire {
    let (tag, position) = match value {
        OperationFrameOrigin::Callable(position) => (b"call__", position),
        OperationFrameOrigin::StaticInitializer(position) => (b"static", position),
        OperationFrameOrigin::DecoratedOriginal(position) => (b"decorg", position),
        OperationFrameOrigin::DecoratorInitializer(position) => (b"decini", position),
        OperationFrameOrigin::ClosedInstance(position) => (b"instnc", position),
        OperationFrameOrigin::Evaluator(position) => (b"eval__", position),
    };
    indexed(tag, position)
}

/// Restore the checked role and position as one selector.
fn read_origin(value: &Wire) -> Result<OperationFrameOrigin, String> {
    let (tag, [position]) = wire_variant(value)? else {
        return Err("invalid native recipe frame role".into());
    };
    let position = read_ordinal(&position.value)?;
    Ok(match tag {
        b"call__" => OperationFrameOrigin::Callable(position),
        b"static" => OperationFrameOrigin::StaticInitializer(position),
        b"decorg" => OperationFrameOrigin::DecoratedOriginal(position),
        b"decini" => OperationFrameOrigin::DecoratorInitializer(position),
        b"instnc" => OperationFrameOrigin::ClosedInstance(position),
        b"eval__" => OperationFrameOrigin::Evaluator(position),
        _ => return Err("invalid native recipe frame role".into()),
    })
}

/// The checked order operators have six stable recipe codes.
fn comparison_code(value: CheckedComparison) -> usize {
    match value {
        CheckedComparison::Equal => 0,
        CheckedComparison::Unequal => 1,
        CheckedComparison::Less => 2,
        CheckedComparison::LessEqual => 3,
        CheckedComparison::Greater => 4,
        CheckedComparison::GreaterEqual => 5,
    }
}

/// Restore a comparison operator without accepting an unrelated scalar opcode.
fn read_comparison_code(value: &Wire) -> Result<CheckedComparison, String> {
    match read_ordinal(value)? {
        0 => Ok(CheckedComparison::Equal),
        1 => Ok(CheckedComparison::Unequal),
        2 => Ok(CheckedComparison::Less),
        3 => Ok(CheckedComparison::LessEqual),
        4 => Ok(CheckedComparison::Greater),
        5 => Ok(CheckedComparison::GreaterEqual),
        _ => Err("invalid native recipe comparison operator".into()),
    }
}

/// Retain the checked order and arity of two race arms.
fn ordinal_pair(pair: [usize; 2]) -> Wire {
    Wire::Tuple(pair.into_iter().map(ordinal).collect())
}

/// Require exactly the original two race arm coordinates.
fn read_ordinal_pair(value: &Wire) -> Result<[usize; 2], String> {
    let [first, second] = tuple_items(value, 2)? else {
        return Err("invalid native recipe ordinal pair".into());
    };
    Ok([read_ordinal(first)?, read_ordinal(second)?])
}

/// Project a one-position alternative through the Plan's positional field identity.
fn indexed(tag: &[u8], position: usize) -> Wire {
    alternative(tag, vec![ordinal(position)])
}

/// Widen a host position into the unsigned Plan wire representation.
fn ordinal(position: usize) -> Wire {
    Wire::Unsigned(position as u128)
}

/// Reject an ordinal which exceeds host addressable positions.
fn read_ordinal(value: &Wire) -> Result<usize, String> {
    usize::try_from(unsigned_value(value)?).map_err(|_| "native recipe ordinal exceeds usize".into())
}

/// Encode the presence of a selected positional reference separately from position zero.
fn write_optional_ordinal(position: Option<usize>) -> Result<Wire, String> {
    optional(&position, |&position| Ok(ordinal(position)))
}

/// Recover a checked positional reference or its explicit absence.
fn read_optional_ordinal(value: &Wire) -> Result<Option<usize>, String> {
    read_optional(value, |children| read_ordinal(&children[0]))
}
