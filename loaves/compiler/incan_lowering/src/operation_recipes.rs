//! Close frame-local operation instructions while their declaration inputs are selected.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::operation_recipe::{
    FrameOperationTable, OperandAccess, OperandSource, OperationEffect, OperationOperand, OperationRecipe,
    OperationResult, OperationRoute, RaceOperation,
};
use internal_models_native::namespace_nominal_records::CheckedRace;
use internal_models_native::namespace_operation_sites::{
    CheckedOperationSites, LexicalComponent, OperationAddress, OperationFactKind, OperationInput, OperationSiteBuilder,
    SiteOrdinal,
};

/// One frame's closure work. Retained projection lends its immutable lexical directory to the result.
#[derive(Default)]
pub(crate) struct OperationClosure {
    authored: OperationSiteBuilder,
    retained: Option<RetainedSites>,
    table: FrameOperationTable,
    nested_sites: Vec<internal_models_native::namespace_operation_sites::LexicalSite>,
    reorder_declarations: bool,
}

/// Index the already admitted fact positions without reopening the checked executable.
struct RetainedSites {
    facts: Vec<((OperationFactKind, usize), OperationAddress)>,
    evaluators: BTreeMap<(SiteOrdinal, LexicalComponent), SiteOrdinal>,
}

impl RetainedSites {
    /// Look up the original checked fact in this frame's compact position index.
    fn fact(&self, key: (OperationFactKind, usize)) -> Option<OperationAddress> {
        let position = self.facts.binary_search_by_key(&key, |(key, _)| *key).ok()?;
        Some(self.facts[position].1)
    }
}

/// Static storage and guard selected in the joined unit before it is assigned effect positions.
pub(crate) struct SelectedScalarCell {
    /// Canonical declaration's final slot in the joined unit.
    pub(crate) slot: usize,
    /// The declaring module initializes this storage before the load.
    pub(crate) initialize: bool,
    /// Runtime storage takes the unit and cell identity as arguments.
    pub(crate) literal: bool,
    /// A declared helper that copies the scalar under the producer's guard.
    pub(crate) helper: Option<usize>,
    /// This operation supplies a replacement to the cell.
    pub(crate) store: bool,
}

impl OperationClosure {
    /// Bind the retained checked directory once before closing any positioned declaration inputs.
    pub(crate) fn retain(&mut self, sites: &CheckedOperationSites) -> Result<(), String> {
        let mut facts = Vec::new();
        for operation in &sites.operations {
            if operation.facts.is_empty() {
                self.table.operations.push(format_text(operation.address));
            } else {
                facts.extend(
                    operation
                        .facts
                        .iter()
                        .map(|fact| ((fact.kind, fact.position), operation.address)),
                );
            }
        }
        facts.sort_unstable_by_key(|(key, _)| *key);
        if facts.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err("multiple native operation addresses select the same checked fact".into());
        }
        let evaluators = sites
            .sites
            .iter()
            .enumerate()
            .filter_map(|(position, site)| match (site.parent, site.component) {
                (Some(parent), component @ (LexicalComponent::RaceArm(_) | LexicalComponent::Evaluator)) => {
                    Some(((parent, component), SiteOrdinal(position)))
                }
                _ => None,
            })
            .collect();
        self.table.sites = Arc::clone(&sites.sites);
        self.retained = Some(RetainedSites { facts, evaluators });
        Ok(())
    }

    /// Resolve the original source call before closing any of its omitted slots.
    pub(crate) fn default_parent(
        &mut self,
        fact: Option<usize>,
        authored: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
    ) -> Option<SiteOrdinal> {
        if let Some(fact) = fact {
            let address = self.retained.as_ref()?.fact((OperationFactKind::NativeCall, fact))?;
            Some(address.site)
        } else {
            authored.map(|(branches, statement)| self.authored.statement(branches, statement))
        }
    }

    /// Resolve a checked fact or authored input to the same admitted lexical address.
    pub(crate) fn fact_address(
        &mut self,
        fact: Option<(OperationFactKind, usize)>,
        authored: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
            OperationInput,
        )>,
    ) -> Option<OperationAddress> {
        if let Some(fact) = fact {
            self.retained.as_ref()?.fact(fact)
        } else {
            authored.map(|(branches, statement, input)| OperationAddress {
                site: self.authored.statement(branches, statement),
                input,
            })
        }
    }

    /// Bind one scalar operation to its selected runtime entry or native guard.
    pub(crate) fn scalar_cell(
        &mut self,
        address: OperationAddress,
        selection: SelectedScalarCell,
        callee: incan_mir_plan_native::Callee,
        declaration: Option<usize>,
        carrier: incan_mir_plan_native::PlanType,
    ) {
        use incan_mir_plan_native::operation_recipe::ScalarCellOperation;

        let target = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee,
            external: None,
            declaration,
        });
        let helper = selection.helper.map(|position| {
            let effect = self.table.effects.len();
            self.table.effects.push(OperationEffect::Helper {
                position,
                evaluator: None,
            });
            effect
        });
        let cell = ScalarCellOperation {
            slot: selection.slot,
            target,
            initialize: selection.initialize,
            literal: selection.literal,
            helper,
        };
        let (route, operands, result) = if selection.store {
            (
                OperationRoute::ScalarWrite(cell),
                vec![OperationOperand {
                    source: OperandSource::Written(0),
                    access: OperandAccess::Copy,
                    ty: Some(carrier),
                }],
                OperationResult::None,
            )
        } else {
            (
                OperationRoute::ScalarRead(cell),
                Vec::new(),
                OperationResult::Temporary(carrier),
            )
        };
        self.table.operations.push(OperationRecipe {
            address,
            route,
            operands,
            result,
        });
    }

    /// Keep a selected default's executable recipes under its caller's original parameter slot.
    pub(crate) fn attach_default(&mut self, parent: SiteOrdinal, slot: usize, mut child: FrameOperationTable) {
        if child.operations.is_empty() {
            return;
        }
        let root = self.nested_site(Some(parent), LexicalComponent::Default(slot));
        let offset = root.0 + 1;
        for site in child.sites.iter() {
            let parent = site.parent.map_or(root, |before| SiteOrdinal(before.0 + offset));
            self.nested_site(Some(parent), site.component);
        }
        for effect in &mut child.effects {
            if let OperationEffect::Helper {
                evaluator: Some(site), ..
            } = effect
            {
                site.0 += offset;
            }
        }
        let effects = self.table.effects.len();
        let results = self.table.operations.len();
        for operation in &mut child.operations {
            operation.address.site.0 += offset;
            crate::default_operation_scopes::offset_operation(operation, effects, results);
        }
        self.table.effects.extend(child.effects);
        self.table.operations.extend(child.operations);
    }

    /// Attach a resumed default using the enclosing call's final effect and helper placement.
    pub(crate) fn attach_deferred_default(
        &mut self,
        parent: SiteOrdinal,
        slot: usize,
        mut child: FrameOperationTable,
        calls: usize,
        helpers: usize,
    ) {
        offset_helpers(&mut child, helpers);
        for effect in &mut child.effects {
            if let OperationEffect::Target {
                declaration: Some(position),
                ..
            } = effect
            {
                *position += calls;
                self.reorder_declarations = true;
            }
        }
        self.attach_default(parent, slot, child);
    }

    /// Shift previously closed operations past the newly selected declarations in source order.
    pub(crate) fn insert_deferred_positions(
        &mut self,
        calls: impl Iterator<Item = (usize, usize)>,
        helpers: impl Iterator<Item = (usize, usize)>,
    ) {
        Self::insert_declaration_effects(&mut self.table, calls);
        insert_helpers(&mut self.table, helpers);
    }

    /// Add one child prefix without copying the retained directory for each omitted slot.
    fn nested_site(&mut self, parent: Option<SiteOrdinal>, component: LexicalComponent) -> SiteOrdinal {
        if self.retained.is_none() {
            return self.authored.intern(parent, component);
        }
        let next = SiteOrdinal(self.table.sites.len() + self.nested_sites.len());
        self.nested_sites
            .push(internal_models_native::namespace_operation_sites::LexicalSite { parent, component });
        next
    }

    /// Close one race from its checked moves and its just-declared pair of callbacks and constructor.
    pub(crate) fn race(
        &mut self,
        fact: Option<usize>,
        race: &CheckedRace,
        result: usize,
        first_helper: usize,
    ) -> Result<(), String> {
        let Some((address, arms)) = self.race_sites(fact, race)? else {
            return Ok(());
        };
        let first = self.table.effects.len();
        let callbacks = [first, first + 1];
        let constructor = first + 2;
        self.table.effects.extend([
            OperationEffect::Helper {
                position: first_helper,
                evaluator: Some(arms[0]),
            },
            OperationEffect::Helper {
                position: first_helper + 1,
                evaluator: Some(arms[1]),
            },
            OperationEffect::Helper {
                position: first_helper + 2,
                evaluator: None,
            },
        ]);
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Race(RaceOperation {
                bindings: race.arms.each_ref().map(|arm| arm.binding),
                callbacks,
                constructor,
            }),
            operands: race
                .arms
                .iter()
                .map(|arm| OperationOperand {
                    source: OperandSource::Local(arm.future),
                    access: OperandAccess::Move,
                    ty: None,
                })
                .collect(),
            result: OperationResult::Local(result),
        });
        Ok(())
    }

    /// Close a callable binding over the evaluator and constructor already issued for that child.
    pub(crate) fn closure_binding(
        &mut self,
        fact: Option<usize>,
        site: &internal_models_native::namespace_nominal_records::ClosureFrameFacts,
        first_helper: usize,
        count: usize,
        pointer: bool,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::ClosureOperation;
        use internal_models_native::namespace_nominal_records::ClosureCaptureAccess;
        let (address, child) = if let Some(position) = fact {
            let Some(retained) = &self.retained else { return Ok(()) };
            let address = retained
                .fact((OperationFactKind::Closure, position))
                .ok_or("checked closure binding has no operation site")?;
            let child = retained
                .evaluators
                .get(&(address.site, LexicalComponent::Evaluator))
                .copied()
                .ok_or("checked closure binding has no evaluator site")?;
            (address, child)
        } else {
            let site = self.authored.statement(&site.branches, site.statement);
            let child = self.authored.intern(Some(site), LexicalComponent::Evaluator);
            (
                OperationAddress {
                    site,
                    input: OperationInput::Primary,
                },
                child,
            )
        };
        let evaluator = self.table.effects.len();
        self.table.effects.push(OperationEffect::Helper {
            position: first_helper,
            evaluator: Some(child),
        });
        let constructor = if count == 2 {
            let effect = self.table.effects.len();
            self.table.effects.push(OperationEffect::Helper {
                position: first_helper + 1,
                evaluator: None,
            });
            Some(effect)
        } else {
            None
        };
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Closure(ClosureOperation {
                evaluator,
                constructor,
                pointer,
            }),
            operands: site
                .capture_sources
                .iter()
                .map(|capture| {
                    let access = match capture.access {
                        ClosureCaptureAccess::Copy => OperandAccess::Copy,
                        ClosureCaptureAccess::Move => OperandAccess::Move,
                        _ => return Err("scoped evaluator has an incompatible capture instruction"),
                    };
                    Ok(OperationOperand {
                        source: OperandSource::Local(capture.source),
                        access,
                        ty: None,
                    })
                })
                .collect::<Result<_, _>>()?,
            result: OperationResult::Local(site.destination),
        });
        Ok(())
    }

    /// Author a no-effect interpolation part with its original index.
    pub(crate) fn format_text(
        &mut self,
        (branches, statement): (
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        ),
        part: usize,
    ) {
        let site = self.authored.statement(branches, statement);
        self.table.operations.push(format_text(OperationAddress {
            site,
            input: OperationInput::FormatPart(part),
        }));
    }

    /// Retain the already selected formatter at its original interpolation input.
    pub(crate) fn format_value(
        &mut self,
        position: Option<usize>,
        authored: Option<(
            (
                &[internal_models_native::namespace_nominal_records::ClosureBranch],
                usize,
            ),
            OperationInput,
        )>,
        style: incan_semantics_core::body_ir::FormatStyle,
        callee: Option<(usize, incan_mir_plan_native::Callee)>,
        direct: Option<(usize, OperandAccess)>,
    ) {
        use incan_mir_plan_native::operation_recipe::FormatOperation;

        let address = if let Some(position) = position {
            self.retained
                .as_ref()
                .and_then(|retained| retained.fact((OperationFactKind::Format, position)))
        } else {
            authored.map(|((branches, statement), input)| {
                let site = self.authored.statement(branches, statement);
                OperationAddress { site, input }
            })
        };
        let Some(address) = address.filter(|address| matches!(address.input, OperationInput::FormatPart(_))) else {
            return;
        };
        let route = if let Some((declaration, callee)) = callee {
            let effect = self.table.effects.len();
            self.table.effects.push(OperationEffect::Target {
                callee,
                external: None,
                declaration: Some(declaration),
            });
            FormatOperation::Native(effect)
        } else {
            FormatOperation::Scalar {
                debug: style == incan_semantics_core::body_ir::FormatStyle::Debug,
            }
        };
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Format(route),
            operands: direct
                .map(|(slot, access)| OperationOperand {
                    source: OperandSource::Local(slot),
                    access,
                    ty: None,
                })
                .into_iter()
                .collect(),
            result: OperationResult::Temporary(incan_mir_plan_native::PlanType::String),
        });
    }

    /// Close scalar formatting with just its checked position and its existing monomorphic ABI.
    pub(crate) fn scalar_formatter(
        &mut self,
        address: OperationAddress,
        external: &incan_mir_plan_native::ExternalFunction,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::FormatOperation;
        let [carrier] = external.parameters.as_slice() else {
            return Err("checked formatter does not accept exactly one scalar".into());
        };
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee: incan_mir_plan_native::Callee {
                kind: incan_mir_plan_native::CalleeKind::External(external.path.clone()),
                span: external.span.clone(),
            },
            external: None,
            declaration: None,
        });
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Format(FormatOperation::Native(effect)),
            operands: vec![OperationOperand {
                source: OperandSource::Written(0),
                access: OperandAccess::Materialize,
                ty: Some(carrier.clone()),
            }],
            result: OperationResult::Temporary(external.return_type.clone()),
        });
        Ok(())
    }

    /// Close the value ABI and both positions of every ordinary written argument.
    pub(crate) fn dynamic_call(
        &mut self,
        address: OperationAddress,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        receiver: incan_mir_plan_native::operation_recipe::DynamicReceiver,
        signature: Vec<incan_mir_plan_native::PlanType>,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::{CallOperation, DynamicReceiver};
        let (_, inputs) = signature.split_last().ok_or("checked callable has no result carrier")?;
        let local = call.receiver.ok_or("checked callable has no callee slot")?;
        let callee = OperationOperand {
            source: OperandSource::Local(local),
            access: match receiver {
                DynamicReceiver::Value => OperandAccess::Copy,
                DynamicReceiver::OwnedClosure | DynamicReceiver::BorrowingClosure => OperandAccess::Shared,
                DynamicReceiver::ExclusiveClosure => OperandAccess::Exclusive,
            },
            ty: None,
        };
        let arguments = call.operands.iter().enumerate().map(|(written, input)| {
            (
                input.parameter,
                OperandSource::Written(written),
                OperandAccess::Materialize,
                None,
            )
        });
        let operands = written_call_operands(inputs.len(), Some(callee), arguments)?;
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Dynamic {
                callee: 0,
                signature,
                receiver,
            }),
            operands,
            result: call.result.map_or(OperationResult::None, OperationResult::Local),
        });
        Ok(())
    }

    /// Close ordinary Rust linkage and written-to-bound operands from the same metadata signature.
    pub(crate) fn external_call(
        &mut self,
        address: OperationAddress,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        external: &incan_mir_plan_native::ExternalFunction,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::CallOperation;
        let arguments = call.operands.iter().enumerate().map(|(written, input)| {
            (
                input.parameter,
                OperandSource::Written(written),
                OperandAccess::Materialize,
                external.parameters.get(input.parameter).cloned(),
            )
        });
        let operands = written_call_operands(external.parameters.len(), None, arguments)?;
        let effect = self.external_effect(external);
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands,
            result: OperationResult::Temporary(external.return_type.clone()),
        });
        Ok(())
    }

    /// Retain the selected source ABI in its bound slots after preparing the same written inputs.
    pub(crate) fn source_call(
        &mut self,
        address: OperationAddress,
        call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
        name: String,
        (parameters, defaults): (Vec<SourceParameter>, Vec<SourceParameter>),
        result: incan_mir_plan_native::PlanType,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::CallOperation;
        use incan_mir_plan_native::{Callee, CalleeKind};
        let count = parameters.len() + defaults.len();
        let written = call
            .operands
            .iter()
            .zip(parameters)
            .enumerate()
            .map(|(written, (input, (ty, access)))| {
                (
                    input.parameter,
                    OperandSource::Written(written),
                    source_input_access(access),
                    Some(ty),
                )
            });
        let omitted = call.defaults.iter().copied().zip(defaults).map(|(slot, (ty, access))| {
            (
                slot,
                OperandSource::Default(slot),
                source_input_access(access),
                Some(ty),
            )
        });
        let operands = written_call_operands(count, None, written.chain(omitted))?;
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee: Callee {
                kind: CalleeKind::Planned(name),
                span: span.clone(),
            },
            external: None,
            declaration: None,
        });
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::Declared(effect)),
            operands,
            result: OperationResult::Temporary(result),
        });
        Ok(())
    }

    /// Retain the verified foreign descriptor as both an executable target and a declaration occurrence.
    pub(crate) fn foreign_call(
        &mut self,
        fact: Option<usize>,
        authored: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
        declaration: usize,
        callee: incan_mir_plan_native::Callee,
    ) -> Result<(), String> {
        let site = if let Some(position) = fact {
            let Some(retained) = &self.retained else { return Ok(()) };
            retained
                .fact((OperationFactKind::Foreign, position))
                .ok_or("checked foreign call has no operation site")?
                .site
        } else if let Some((branches, statement)) = authored {
            self.authored.statement(branches, statement)
        } else {
            return Ok(());
        };
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee,
            external: None,
            declaration: Some(declaration),
        });
        self.table.operations.push(OperationRecipe {
            address: OperationAddress {
                site,
                input: OperationInput::Primary,
            },
            route: OperationRoute::Call(incan_mir_plan_native::operation_recipe::CallOperation::Declared(effect)),
            // The declaration already holds one ordered carrier for each written operand.
            operands: Vec::new(),
            result: OperationResult::None,
        });
        Ok(())
    }

    /// Rebase shared declaration occurrences through the existing deferred effect insertion order.
    fn insert_declaration_effects(table: &mut FrameOperationTable, insertions: impl Iterator<Item = (usize, usize)>) {
        let mut insertions = insertions.peekable();
        let mut offset = 0;
        for effect in &mut table.effects {
            let OperationEffect::Target {
                declaration: Some(position),
                ..
            } = effect
            else {
                continue;
            };
            while let Some(&(before, count)) = insertions.peek() {
                if before > *position {
                    break;
                }
                offset += count;
                insertions.next();
            }
            *position += offset;
        }
    }

    /// Close a vector method from the exact declared target, callable arguments and native result.
    pub(crate) fn collection_call(
        &mut self,
        fact: Option<usize>,
        input: OperationInput,
        lexical: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
        selected: Option<(
            incan_mir_plan_native::PlanType,
            &incan_mir_plan_native::ExternalFunction,
            Option<incan_mir_plan_native::operation_recipe::HashAction>,
        )>,
    ) -> Result<(), String> {
        let address = if let Some(position) = fact {
            let Some(retained) = &self.retained else { return Ok(()) };
            retained
                .fact((OperationFactKind::Collection, position))
                .ok_or("checked collection call has no operation site")?
        } else if let Some((branches, statement)) = lexical {
            OperationAddress {
                site: self.authored.statement(branches, statement),
                input,
            }
        } else {
            return Ok(());
        };
        self.collection_at(address, selected, |_| OperandAccess::Materialize);
        Ok(())
    }

    /// Close the shared receiver and copied signed key of a checked indexed value.
    pub(crate) fn indexed_value(
        &mut self,
        address: OperationAddress,
        receiver: incan_mir_plan_native::PlanType,
        external: &incan_mir_plan_native::ExternalFunction,
    ) {
        self.collection_at(address, Some((receiver, external, None)), |index| {
            if index == 0 {
                OperandAccess::Shared
            } else {
                OperandAccess::Copy
            }
        });
    }

    /// Bind one already positioned collection read or method to its selected receiver and native ABI.
    fn collection_at(
        &mut self,
        address: OperationAddress,
        selected: Option<(
            incan_mir_plan_native::PlanType,
            &incan_mir_plan_native::ExternalFunction,
            Option<incan_mir_plan_native::operation_recipe::HashAction>,
        )>,
        access: impl Fn(usize) -> OperandAccess,
    ) {
        use incan_mir_plan_native::operation_recipe::{CollectionOperation, OperationRefusal};

        let Some((receiver, external, hash_action)) = selected else {
            self.table.operations.push(OperationRecipe {
                address,
                route: OperationRoute::Refusal(OperationRefusal::Operand(0)),
                operands: Vec::new(),
                result: OperationResult::None,
            });
            return;
        };
        let effect = self.external_effect(external);
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Collection(CollectionOperation {
                receiver,
                effect: Some(effect),
                hash_action,
            }),
            operands: external
                .parameters
                .iter()
                .enumerate()
                .map(|(index, ty)| OperationOperand {
                    source: index
                        .checked_sub(1)
                        .map_or(OperandSource::Receiver, OperandSource::Written),
                    access: access(index),
                    ty: Some(ty.clone()),
                })
                .collect(),
            result: OperationResult::Temporary(external.return_type.clone()),
        });
    }

    /// Close the receiver's optional view and membership through the one checked selector.
    pub(crate) fn membership(
        &mut self,
        position: Option<usize>,
        lexical: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
        receiver: incan_mir_plan_native::PlanType,
        contains: &incan_mir_plan_native::ExternalFunction,
        view: Option<&incan_mir_plan_native::ExternalFunction>,
    ) -> Result<(), String> {
        use incan_mir_plan_native::PlanType;
        use incan_mir_plan_native::operation_recipe::{MembershipOperation, MembershipView};

        let input = OperationInput::Receiver;
        let Some(address) = self.fact_address(
            position.map(|position| (OperationFactKind::Collection, position)),
            lexical.map(|(branches, statement)| (branches, statement, input)),
        ) else {
            return Ok(());
        };
        let view = view
            .map(|view| {
                let [input] = view.parameters.as_slice() else {
                    return Err("checked membership view lost its vector loan");
                };
                Ok(MembershipView {
                    effect: self.external_effect(view),
                    input: input.clone(),
                })
            })
            .transpose()?;
        let predicate = self.external_effect(contains);
        let [container, needle] = contains.parameters.as_slice() else {
            return Err("checked membership has an incompatible native ABI".into());
        };
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Membership(MembershipOperation {
                receiver,
                predicate,
                view,
            }),
            operands: vec![
                OperationOperand {
                    source: OperandSource::Receiver,
                    access: OperandAccess::Shared,
                    ty: Some(container.clone()),
                },
                OperationOperand {
                    source: OperandSource::Written(0),
                    access: OperandAccess::Materialize,
                    ty: Some(needle.clone()),
                },
            ],
            result: OperationResult::Temporary(PlanType::Bool),
        });
        Ok(())
    }

    /// Retain the selected native target without duplicating a second effect occurrence.
    fn external_effect(&mut self, external: &incan_mir_plan_native::ExternalFunction) -> usize {
        use incan_mir_plan_native::{Callee, CalleeKind};
        let kind = if external.type_arguments.is_empty() {
            CalleeKind::External(external.path.clone())
        } else {
            CalleeKind::Instantiated(external.path.clone(), external.type_arguments.clone())
        };
        let effect = self.table.effects.len();
        self.table.effects.push(OperationEffect::Target {
            callee: Callee {
                kind,
                span: external.span.clone(),
            },
            external: None,
            declaration: None,
        });
        effect
    }

    /// Record the one owning pointer adapter prepared for a written call argument.
    pub(crate) fn forward_pointer(
        &mut self,
        fact: Option<usize>,
        argument: &internal_models_native::namespace_nominal_records::CallableArgumentFacts,
        first_helper: usize,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::CallOperation;

        let input = OperationInput::BoundParameter(argument.slot);
        let address = if let Some(position) = fact {
            let Some(retained) = &self.retained else { return Ok(()) };
            retained
                .fact((OperationFactKind::CallableArgument, position))
                .ok_or("checked pointer argument has no operation site")?
        } else {
            OperationAddress {
                site: self.authored.statement(&argument.branches, argument.statement),
                input,
            }
        };
        let evaluator = self.table.effects.len();
        let constructor = evaluator + 1;
        self.table.effects.extend([
            OperationEffect::Helper {
                position: first_helper,
                evaluator: None,
            },
            OperationEffect::Helper {
                position: first_helper + 1,
                evaluator: None,
            },
        ]);
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Call(CallOperation::ForwardPointer { evaluator, constructor }),
            operands: Vec::new(),
            result: OperationResult::None,
        });
        Ok(())
    }

    /// Rebase shared helpers before appending later call-argument helpers in placed declaration order.
    pub(crate) fn rebase(&mut self, preceding_helpers: usize) {
        offset_helpers(&mut self.table, preceding_helpers);
    }

    /// Close either the exact selected guard or the explicit ordinary outcome for this checked candidate.
    pub(crate) fn comparison(
        &mut self,
        fact: Option<usize>,
        read: &internal_models_native::namespace_nominal_records::StaticCollectionReadFacts,
        operator: internal_models_native::namespace_nominal_records::CheckedComparison,
        guarded: Option<(
            usize,
            usize,
            incan_mir_plan_native::Callee,
            usize,
            incan_mir_plan_native::Projection,
            incan_mir_plan_native::operation_recipe::GuardedArgument,
            incan_mir_plan_native::operation_recipe::GuardedComparisonBody<incan_mir_plan_native::Callee>,
        )>,
    ) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::{
            ComparisonInstruction, ComparisonOperation, GuardedComparisonRecipe,
        };

        let address = if let Some(fact) = fact {
            let Some(retained) = &self.retained else { return Ok(()) };
            retained
                .fact((OperationFactKind::StaticCollection, fact))
                .ok_or("checked comparison has no operation site")?
        } else {
            OperationAddress {
                site: self
                    .authored
                    .statement(&read.receiver.branches, read.receiver.statement),
                input: OperationInput::Primary,
            }
        };
        let instruction = if let Some((position, declaration, callee, slot, projection, argument, body)) = guarded {
            let effect = self.table.effects.len();
            let helper = effect + 1;
            self.table.effects.extend([
                OperationEffect::Target {
                    callee,
                    external: None,
                    declaration: Some(declaration),
                },
                OperationEffect::Helper {
                    position,
                    evaluator: None,
                },
            ]);
            let body = body.map_target(|callee| {
                let position = self.table.effects.len();
                self.table.effects.push(OperationEffect::Target {
                    callee,
                    external: None,
                    declaration: None,
                });
                position
            });
            ComparisonInstruction::Guarded(GuardedComparisonRecipe {
                effect,
                helper,
                slot,
                reversed: read.reversed,
                projection,
                argument,
                body,
            })
        } else {
            ComparisonInstruction::Inline
        };
        self.table.operations.push(OperationRecipe {
            address,
            route: OperationRoute::Compare(ComparisonOperation { operator, instruction }),
            operands: Vec::new(),
            result: OperationResult::Temporary(incan_mir_plan_native::PlanType::Bool),
        });
        Ok(())
    }

    /// Borrow retained positions or intern the same checked branch vocabulary for direct source.
    fn race_sites(
        &mut self,
        fact: Option<usize>,
        race: &CheckedRace,
    ) -> Result<Option<(OperationAddress, [SiteOrdinal; 2])>, String> {
        if let Some(fact) = fact {
            let Some(retained) = &self.retained else {
                return Ok(None);
            };
            let address = retained
                .fact((OperationFactKind::Collection, fact))
                .ok_or("checked race has no operation site")?;
            let arm = |position| {
                retained
                    .evaluators
                    .get(&(address.site, LexicalComponent::RaceArm(position)))
                    .copied()
                    .ok_or("checked race has no evaluator site")
            };
            return Ok(Some((address, [arm(0)?, arm(1)?])));
        }
        let site = self.authored.statement(&race.branches, race.statement);
        let arms = [0, 1].map(|arm| self.authored.intern(Some(site), LexicalComponent::RaceArm(arm)));
        Ok(Some((
            OperationAddress {
                site,
                input: OperationInput::Primary,
            },
            arms,
        )))
    }

    /// Move the closed table to the declaration and account for any generated helpers it already owned.
    pub(crate) fn finish(mut self, preceding_helpers: usize) -> FrameOperationTable {
        if self.table.operations.is_empty() {
            self.table.sites = Arc::default();
        } else if self.retained.is_none() {
            self.table.sites = self.authored.finish().into();
        } else if !self.nested_sites.is_empty() {
            let mut sites = self.table.sites.to_vec();
            sites.extend(self.nested_sites);
            self.table.sites = sites.into();
        }
        offset_helpers(&mut self.table, preceding_helpers);
        if self.reorder_declarations {
            order_declaration_occurrences(&mut self.table);
        }
        self.table
    }
}

/// Inline text changes the containing format without evaluating a native value.
fn format_text(address: OperationAddress) -> OperationRecipe {
    OperationRecipe {
        address,
        route: OperationRoute::Format(incan_mir_plan_native::operation_recipe::FormatOperation::Text),
        operands: Vec::new(),
        result: OperationResult::None,
    }
}

/// One source parameter ABI and the checked access selected for its caller.
type SourceParameter = (incan_mir_plan_native::PlanType, incan_semantics_core::IncanInputAccess);

/// Keep authored and inferred input access distinct at the selected source operand boundary.
fn source_input_access(access: incan_semantics_core::IncanInputAccess) -> OperandAccess {
    use incan_semantics_core::IncanInputAccess;
    match access {
        IncanInputAccess::Inferred => OperandAccess::Materialize,
        IncanInputAccess::Shared => OperandAccess::Shared,
        IncanInputAccess::Exclusive => OperandAccess::Exclusive,
        IncanInputAccess::Owned => OperandAccess::OwnedInput,
        IncanInputAccess::InferredShared => OperandAccess::InferredShared,
    }
}

/// Place checked written and omitted coordinates in their selected ABI slots.
fn written_call_operands(
    count: usize,
    receiver: Option<OperationOperand>,
    inputs: impl Iterator<
        Item = (
            usize,
            OperandSource,
            OperandAccess,
            Option<incan_mir_plan_native::PlanType>,
        ),
    >,
) -> Result<Vec<OperationOperand>, String> {
    let offset = usize::from(receiver.is_some());
    let mut arguments = receiver
        .map(Some)
        .into_iter()
        .chain(std::iter::repeat_with(|| None).take(count))
        .collect::<Vec<_>>();
    for (bound, source, access, ty) in inputs {
        let argument = arguments
            .get_mut(bound + offset)
            .ok_or("checked callable has an invalid bound slot")?;
        if argument.replace(OperationOperand { source, access, ty }).is_some() {
            return Err("checked callable binds a parameter twice".into());
        }
    }
    arguments
        .into_iter()
        .collect::<Option<_>>()
        .ok_or("checked callable left a parameter unbound".into())
}

/// Keep each placed checked declaration occurrence in the typed effect pool or the independent header list.
pub(crate) fn compact_native_effects(
    table: &FrameOperationTable,
    declarations: &mut Vec<incan_mir_plan_native::Callee>,
) -> Result<(), String> {
    let mut positioned = table.declaration_effects().peekable();
    if positioned.peek().is_none() {
        return Ok(());
    }
    let mut position = 0;
    let mut valid = true;
    declarations.retain(|effect| {
        let shared = positioned.peek().is_some_and(|(next, _)| *next == position);
        if shared && let Some((_, typed)) = positioned.next() {
            valid &= effect == typed;
        }
        position += 1;
        !shared
    });
    if !valid || positioned.next().is_some() {
        return Err("native operation target disagrees with its declaration occurrence".into());
    }
    Ok(())
}

/// Check that typed declaration positions can be merged with the paired independent header effects.
pub(crate) fn verify_native_effects(table: &FrameOperationTable, independent_count: usize) -> Result<(), String> {
    let (shared, last) = table
        .declaration_effects()
        .fold((0, None), |(count, _), (position, _)| (count + 1, Some(position)));
    if last.is_some_and(|position| position >= independent_count + shared) {
        return Err("native operation effects disagree with the paired declaration extent".into());
    }
    Ok(())
}

/// Rebase helper references on the placed roster without copying any helper declaration or ABI.
pub(crate) fn offset_helpers(table: &mut FrameOperationTable, offset: usize) {
    for effect in &mut table.effects {
        if let OperationEffect::Helper { position, .. } = effect {
            *position += offset;
        }
    }
}

/// Place resumed targets among the already closed occurrences, preserving every shared effect reference.
fn order_declaration_occurrences(table: &mut FrameOperationTable) {
    let slots: Vec<_> = table
        .effects
        .iter()
        .enumerate()
        .filter_map(|(slot, effect)| effect.declared_target().map(|(position, _)| (slot, position)))
        .collect();
    let mut ordered = slots.clone();
    ordered.sort_unstable_by_key(|(_, position)| *position);
    let mut placement: Vec<_> = (0..table.effects.len()).collect();
    for ((slot, _), (before, _)) in slots.into_iter().zip(ordered) {
        placement[before] = slot;
    }
    for operation in &mut table.operations {
        crate::default_operation_scopes::place_effects(operation, |effect| placement[effect]);
    }
    for slot in 0..placement.len() {
        while placement[slot] != slot {
            let destination = placement[slot];
            table.effects.swap(slot, destination);
            placement.swap(slot, destination);
        }
    }
}

/// Move only the eager declarations referenced by the frame's closed native operations.
pub(crate) fn lend_eager_helpers(
    table: &FrameOperationTable,
    declarations: Vec<crate::closure_evaluator::LiftedDeclaration>,
    borrowed: &mut BTreeMap<usize, Arc<crate::closure_evaluator::LiftedDeclaration>>,
) -> Result<(), String> {
    let scopes = declarations.iter().filter_map(|declaration| match declaration {
        crate::closure_evaluator::LiftedDeclaration::Evaluator(evaluator) => evaluator.operations.as_deref(),
        _ => None,
    });
    let mut positions: Vec<_> = std::iter::once(table)
        .chain(scopes)
        .flat_map(|table| &table.effects)
        .filter_map(|effect| match effect {
            OperationEffect::Helper { position, .. } if !borrowed.contains_key(position) => Some(*position),
            _ => None,
        })
        .collect();
    positions.sort_unstable();
    positions.dedup();
    let mut declarations = declarations.into_iter().enumerate();
    for position in positions {
        let (_, declaration) = declarations
            .find(|(index, _)| *index == position)
            .ok_or("eager operation helper lost its declared position")?;
        borrowed.insert(position, Arc::new(declaration));
    }
    Ok(())
}

/// Apply ordered declaration insertions before the frame's helpers are placed in the unit roster.
pub(crate) fn insert_helpers(table: &mut FrameOperationTable, inserts: impl Iterator<Item = (usize, usize)>) {
    let boundaries: Vec<_> = inserts
        .filter(|&(_, count)| count != 0)
        .scan(0, |offset, (position, count)| {
            *offset += count;
            Some((position, *offset))
        })
        .collect();
    if boundaries.is_empty() {
        return;
    }
    for effect in &mut table.effects {
        if let OperationEffect::Helper { position, .. } = effect {
            let end = boundaries.partition_point(|(at, _)| *at <= *position);
            if let Some((_, count)) = boundaries[..end].last() {
                *position += count;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OperationClosure, insert_helpers, offset_helpers};
    use incan_mir_plan_native::operation_recipe::OperationEffect;
    use internal_models_native::namespace_nominal_records::{
        CheckedRace, CheckedRaceArm, ClosureBranch, ClosureRegion,
    };
    use internal_models_native::namespace_operation_sites::{
        CheckedOperation, CheckedOperationSites, LexicalComponent, OperationAddress, OperationFact, OperationFactKind,
        OperationInput, OperationSiteBuilder,
    };
    use std::sync::Arc;

    /// Direct and positioned declaration closure agree on the same local moves, evaluator sites, and placed helpers.
    #[test]
    fn race_recipe_reuses_the_checked_directory_and_placed_helpers() -> Result<(), String> {
        let race = CheckedRace {
            arms: [
                CheckedRaceArm { future: 0, binding: 2 },
                CheckedRaceArm { future: 1, binding: 3 },
            ],
            statement: 6,
            branches: vec![ClosureBranch {
                statement: 4,
                region: ClosureRegion::Match { arm: 2, body: true },
            }],
        };
        let mut sites = OperationSiteBuilder::default();
        let site = sites.statement(&race.branches, race.statement);
        for arm in 0..2 {
            sites.intern(Some(site), LexicalComponent::RaceArm(arm));
        }
        let sites = CheckedOperationSites {
            sites: sites.finish().into(),
            operations: vec![CheckedOperation {
                address: OperationAddress {
                    site,
                    input: OperationInput::Primary,
                },
                facts: vec![OperationFact {
                    kind: OperationFactKind::Collection,
                    position: 4,
                }],
            }],
        };

        let mut authored = OperationClosure::default();
        authored.race(None, &race, 5, 2)?;
        let mut retained = OperationClosure::default();
        retained.retain(&sites)?;
        retained.race(Some(4), &race, 5, 2)?;
        let mut retained = retained.finish(1);
        assert!(Arc::ptr_eq(&retained.sites, &sites.sites));
        assert!(retained == authored.finish(1));

        insert_helpers(&mut retained, [(2, 1), (4, 2), (7, 9)].into_iter());
        offset_helpers(&mut retained, 10);
        assert!(matches!(
            retained.effects.as_slice(),
            [
                OperationEffect::Helper {
                    position: 14,
                    evaluator: Some(_)
                },
                OperationEffect::Helper {
                    position: 17,
                    evaluator: Some(_)
                },
                OperationEffect::Helper {
                    position: 18,
                    evaluator: None
                },
            ]
        ));
        Ok(())
    }
}
