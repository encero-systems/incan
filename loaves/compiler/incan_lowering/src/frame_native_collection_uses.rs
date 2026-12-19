//! Prepare checked collection calls and any native iterator helper bodies they require.

use incan_mir_plan_native::{EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::{CollectionCallFacts, CollectionCallKind};

use super::FrameDependencies;
use crate::frame_collection_uses::declare_collection_call;
use crate::function_frames::FrameSelection;

impl FrameSelection<'_> {
    /// Declare each selected collection operation and any lifted helper the checked source requires.
    pub(super) fn declare_collection_input(
        &self,
        call: &CollectionCallFacts,
        pairs: &[i64],
        intrinsics: &[EnumDeclaration],
        native_owner: &str,
        span: &SourceSpan,
        dependencies: &mut FrameDependencies<'_>,
    ) -> Result<(), String> {
        match &call.kind {
            CollectionCallKind::TupleOperand(input) => {
                return crate::frame_source_operands::declare_tuple_operand(
                    self,
                    call.local,
                    input,
                    intrinsics,
                    (native_owner, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::ProjectedReturn(input) => {
                return crate::frame_source_operands::declare_projected_return(
                    self,
                    input,
                    intrinsics,
                    (native_owner, call.local, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::SpreadLiteral { fields, entries } => {
                let output = crate::frame_collection_uses::selected_field_type(self, call.local, fields, intrinsics)?;
                return crate::frame_literal_spreads::declare_literal(
                    self,
                    output,
                    entries,
                    intrinsics,
                    (native_owner, call.local, span),
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
                );
            }
            CollectionCallKind::FrozenGenerator(facts) => {
                return crate::frame_generator_expressions::declare_frozen(
                    self,
                    call.local,
                    facts,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorExpression(facts) => {
                return crate::frame_generator_expressions::declare_local(
                    self,
                    call.local,
                    facts,
                    pairs,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorMember(facts) => {
                for argument in &facts.arguments {
                    dependencies.stored_items.retain_observed_item(argument);
                }
                return crate::frame_generator_members::declare_member(
                    self,
                    call.local,
                    facts,
                    pairs,
                    intrinsics,
                    native_owner,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                    &mut dependencies.guarded_helpers,
                );
            }
            CollectionCallKind::GeneratorZip(inputs) => {
                return crate::frame_generator_members::declare_zip(
                    self,
                    call.local,
                    inputs,
                    pairs,
                    intrinsics,
                    span,
                    &mut dependencies.externals,
                    &mut dependencies.calls,
                );
            }
            _ => {}
        }
        declare_collection_call(
            self,
            call,
            intrinsics,
            (native_owner, span),
            &mut dependencies.externals,
            &mut dependencies.calls,
            (&mut dependencies.stored_items, &mut dependencies.guarded_helpers),
        )
    }
}
