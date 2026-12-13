//! Declare checked static writes and collection reads before opening their enclosing body.

use incan_mir_plan_native::{Callee, EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::StaticFieldWriteFacts;

use super::FrameDependencies;
use crate::closure_evaluator::LiftedDeclaration;
use crate::function_frames::FrameSelection;

impl FrameSelection<'_> {
    /// Admit the helper signature and static guard for a checked shared collection read.
    pub(super) fn declare_static_collection_read(
        &self,
        read: &internal_models_native::namespace_nominal_records::StaticCollectionReadFacts,
        native_owner: &str,
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some((header, kind)) = crate::frame_static_collections::declare_read(
            self,
            read,
            native_owner,
            intrinsics,
            span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )? {
            dependencies
                .guarded_helpers
                .push(LiftedDeclaration::StaticCollectionRead(header));
            dependencies.calls.push(Callee {
                kind,
                span: span.clone(),
            });
        }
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
