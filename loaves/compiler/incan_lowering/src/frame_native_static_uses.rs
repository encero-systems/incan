//! Declare checked static writes and collection reads before opening their enclosing body.

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::{StaticAccessFacts, StaticFieldWriteFacts};
use internal_models_native::namespace_operation_sites::OperationAddress;

use super::FrameDependencies;
use crate::closure_evaluator::LiftedDeclaration;
use crate::function_frames::FrameSelection;
use crate::static_guards::GuardedReadSignature;

impl FrameSelection<'_> {
    /// Admit the helper signature and static guard for a checked shared collection read.
    pub(super) fn declare_static_collection_read(
        &self,
        (read, fact, result): (
            &internal_models_native::namespace_nominal_records::StaticCollectionReadFacts,
            Option<usize>,
            Option<OperationAddress>,
        ),
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use internal_models_native::namespace_nominal_records::StaticCollectionOperation;
        if let Some(address) = result {
            let store = read
                .operation
                .scalar_store()
                .ok_or("positioned scalar lost its checked read or write intent")?;
            return self.declare_scalar_result(
                &read.storage,
                (address, store),
                native_owner,
                intrinsics,
                span,
                dependencies,
            );
        }
        if let StaticCollectionOperation::TextComparison(operator)
        | StaticCollectionOperation::StructuralComparison(operator) = read.operation
        {
            let closed = super::guarded_comparison::close(
                self,
                read,
                native_owner,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            let guarded = closed.map(|closed| {
                let super::guarded_comparison::GuardedSelection {
                    signature,
                    kind,
                    slot,
                    projection,
                    argument,
                    body,
                } = closed;
                let declaration = dependencies.calls.len();
                let helper = dependencies.retain_static_reader(signature, kind.clone(), span);
                (
                    helper,
                    declaration,
                    incan_mir_plan_native::Callee {
                        kind,
                        span: span.clone(),
                    },
                    slot,
                    projection,
                    argument,
                    body,
                )
            });
            return dependencies.operations.comparison(fact, read, operator, guarded);
        }
        if let Some((header, kind)) = crate::frame_static_collections::declare_read(
            self,
            read,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies.retain_static_reader(header, kind, span);
        }
        Ok(())
    }

    /// Declare a whole snapshot and attach any linked reader to the body that supplies its inputs.
    pub(super) fn declare_static_snapshot(
        &self,
        access: &StaticAccessFacts,
        result: Option<OperationAddress>,
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some(address) = result {
            return self.declare_scalar_result(access, (address, false), native_owner, intrinsics, span, dependencies);
        }
        if let Some((header, kind)) = crate::frame_static_access::declare_access(
            self,
            access,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies.retain_static_reader(header, kind, span);
        }
        Ok(())
    }

    /// Resolve a checked scalar against the joined cell declaration before its executable opens.
    fn declare_scalar_result(
        &self,
        access: &StaticAccessFacts,
        (address, store): (OperationAddress, bool),
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        use crate::computed_statics::{has_native_static_cell, is_computed_static, linked_static};
        use crate::operation_recipes::SelectedScalarCell;

        let slot = crate::decls::static_slot_for(&self.program.statics, &access.storage, &access.storage_type)?;
        let cell = &self.program.statics[slot];
        let carrier = crate::layout_types::native_source_type(
            &self.program.constructors,
            &self.program.nominals,
            &self.program.enums,
            self.unions,
            &access.storage_type,
            intrinsics,
            self.file,
        )?;
        let guarded = has_native_static_cell(cell);
        let initialize = if guarded { is_computed_static(cell) } else { store };
        let (target, placed, literal, helper) = if guarded && store && linked_static(cell).is_none() {
            let placed = dependencies.calls.len();
            let target = Callee {
                kind: CalleeKind::StaticStore(crate::plan_indices::plan_index(slot)),
                span: span.clone(),
            };
            dependencies.calls.push(target.clone());
            (target, Some(placed), false, None)
        } else if guarded && !store {
            let placed = dependencies.calls.len();
            let declared = crate::frame_static_access::declare_native_cell_access(
                self,
                slot,
                access,
                Some(&carrier),
                native_owner,
                intrinsics,
                span,
                &mut dependencies.externals,
                &mut dependencies.calls,
            )?;
            let helper = declared.map(|(header, target)| dependencies.retain_static_reader(header, target, span));
            let target = dependencies
                .calls
                .get(placed)
                .ok_or("prepared scalar has no guarded load")?
                .clone();
            (target, Some(placed), false, helper)
        } else {
            let external = crate::frame_static_access::declare_scalar_access(cell, &carrier, store, span)?;
            let literal = external.parameters.len() == 3;
            let target = Callee {
                kind: CalleeKind::External(external.path.clone()),
                span: span.clone(),
            };
            dependencies.externals.push(external);
            (target, None, literal, None)
        };
        dependencies.operations.scalar_cell(
            address,
            SelectedScalarCell {
                slot,
                initialize,
                literal,
                helper,
                store,
            },
            target,
            placed,
            carrier,
        );
        Ok(())
    }

    /// Admit the writer's callable header and register the guard as an effect of its enclosing frame.
    pub(super) fn declare_static_write(
        &self,
        write: &StaticFieldWriteFacts,
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some((writer, kind)) = crate::frame_static_writer::declare_field_write(
            self,
            write,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies
                .guarded_helpers
                .push(LiftedDeclaration::StaticFieldWriter(writer));
            dependencies.calls.push(Callee {
                kind,
                span: span.clone(),
            });
        }
        Ok(())
    }
}

impl FrameDependencies<'_> {
    /// Register each observed call and retain one helper for a shared reader of the same checked cell.
    ///
    /// A field copier is lent to the frame's executable, which builds the copier's body from its declared copy.
    fn retain_static_reader(&mut self, header: GuardedReadSignature, kind: CalleeKind, span: &SourceSpan) -> usize {
        let copier = header.field_copy.is_some();
        let position = self
            .guarded_helpers
            .iter()
            .position(|declared| declared.signature().name == header.name)
            .unwrap_or_else(|| {
                let position = self.guarded_helpers.len();
                self.guarded_helpers
                    .push(LiftedDeclaration::StaticCollectionRead(header));
                position
            });
        self.calls.push(Callee {
            kind,
            span: span.clone(),
        });
        if copier {
            self.operations.lend_helper(position);
        }
        position
    }
}
