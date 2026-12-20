//! Exact owner and operation selectors for missing-recipe mutations.

/// A required missing-row check for the reached code in this fixture.
pub(super) enum RecipeOmission {
    Race,
    RaceArmFormat,
    RaceArmScalar,
    FormatText,
    PrintScalar,
    PrintText,
    AssertMessage,
    StringScalar,
    DebugScalar,
    DebugList,
    DebugModel,
    DebugField,
    DeferredDefault,
    HashLength,
    HashInsert,
    VectorMembership,
    VectorIndex,
    SliceIndex,
    HashMembership,
    BorrowedHashMembership,
    ClosureBinding,
    ClosureScalar,
    GuardedNone,
    ValueCall,
    RustCall,
    RustCallbackCall,
    SourceCall,
    GenericSourceCall,
    SourceReceiverCall,
    SourceReceiverSlots,
    SourceDefaultCall,
    GenericCallback,
    ValidationError,
    UnwrapNone,
    UnwrapErr,
    ModelJson,
}

impl RecipeOmission {
    /// Name the exact fixture owner of the mutation.
    fn owner_suffix(&self) -> &'static str {
        match self {
            Self::Race => "race_answer",
            Self::RaceArmFormat | Self::RaceArmScalar => "_r0",
            Self::FormatText => "format_diagnostic_fields",
            Self::PrintScalar => "print_selected_scalar",
            Self::PrintText => "print_selected_text",
            Self::AssertMessage => "require_condition",
            Self::StringScalar => "stringify_selected_scalar",
            Self::DebugScalar => "debug_selected_scalar",
            Self::DebugList => "debug_selected_list",
            Self::DebugModel => "debug_selected_model",
            Self::DebugField => "debug_selected_field",
            Self::DeferredDefault => "format_with_deferred_default",
            Self::HashLength => "hash_length",
            Self::HashInsert => "hash_update",
            Self::VectorMembership => "local_vector_membership",
            Self::VectorIndex => "copied_vector_index",
            Self::SliceIndex => "borrowed_slice_index",
            Self::HashMembership => "local_hash_membership",
            Self::BorrowedHashMembership => "hash_borrowed_key",
            Self::ClosureBinding => "formatted_evaluator",
            Self::ClosureScalar => "",
            Self::GuardedNone => "guarded_none_check",
            Self::ValueCall => "invoke_bound_callable",
            Self::RustCall => "call_declared_rust",
            Self::RustCallbackCall => "apply_native_callback",
            Self::SourceCall => "sum_nested",
            Self::GenericSourceCall => "call_declared_generic",
            Self::SourceReceiverCall => "call_declared_method",
            Self::SourceReceiverSlots => "call_declared_method_slots",
            Self::SourceDefaultCall => "format_with_omitted_input",
            Self::GenericCallback => "invoke_layout_check",
            Self::ValidationError => "make_selected_error",
            Self::UnwrapNone => "unwrap_selected_option",
            Self::UnwrapErr => "unwrap_selected_result",
            Self::ModelJson => "write_selected_json",
        }
    }

    /// Identify the operation that has to exist before the test can remove it.
    pub(super) fn selects(&self, recipe: &incan_mir_plan_native::operation_recipe::OperationRecipe) -> bool {
        let route = &recipe.route;
        use incan_mir_plan_native::operation_recipe::{
            CallOperation, ComparisonInstruction, FormatOperation, GuardedComparisonBody, HashAction, OperationRoute,
        };
        if matches!(self, Self::DebugModel | Self::DebugField) {
            use incan_mir_plan_native::operation_recipe::{OperandAccess, OperandSource};
            return matches!(route, OperationRoute::Format(FormatOperation::Native(_)))
                && matches!(recipe.operands.as_slice(), [operand]
                    if operand.access == OperandAccess::Shared && matches!(operand.source, OperandSource::Local(_)));
        }
        if matches!(self, Self::RustCallbackCall) {
            use incan_mir_plan_native::PlanType;
            return matches!(route, OperationRoute::Call(CallOperation::Declared(_)))
                && recipe.operands.iter().any(|operand| {
                    matches!(
                        operand.ty,
                        Some(PlanType::Closure(_) | PlanType::NativeClosure(..) | PlanType::BorrowingClosure(_))
                    )
                });
        }
        if matches!(self, Self::ValidationError) {
            use incan_mir_plan_native::PlanType;
            use incan_mir_plan_native::operation_recipe::OperationResult;
            return matches!(route, OperationRoute::Call(CallOperation::Declared(_)))
                && recipe.result == OperationResult::Temporary(PlanType::ValidationError);
        }
        if matches!(self, Self::UnwrapNone | Self::UnwrapErr) {
            use incan_mir_plan_native::PlanType;
            use incan_mir_plan_native::operation_recipe::OperationResult;
            return matches!(route, OperationRoute::Call(CallOperation::Declared(_)))
                && recipe.result == OperationResult::Temporary(PlanType::Unit)
                && recipe.operands.len() == usize::from(matches!(self, Self::UnwrapErr));
        }
        if matches!(self, Self::ModelJson) {
            use incan_mir_plan_native::operation_recipe::OperandAccess;
            return matches!(route, OperationRoute::Call(CallOperation::Declared(_)))
                && matches!(recipe.operands.as_slice(), [operand] if operand.access == OperandAccess::Shared);
        }
        if matches!(self, Self::GuardedNone) {
            return matches!(route, OperationRoute::Compare(comparison)
                if matches!(&comparison.instruction, ComparisonInstruction::Guarded(guarded)
                    if matches!(guarded.body, GuardedComparisonBody::NoneTag)));
        }
        if matches!(self, Self::HashInsert) {
            return matches!(route, OperationRoute::Collection(collection) if collection.hash_action == Some(HashAction::Insert));
        }
        matches!(
            (self, route),
            (Self::Race, OperationRoute::Race(_))
                | (Self::RaceArmScalar, OperationRoute::Format(FormatOperation::Native(_)))
                | (
                    Self::PrintScalar
                        | Self::PrintText
                        | Self::AssertMessage
                        | Self::StringScalar
                        | Self::DebugScalar
                        | Self::DebugList,
                    OperationRoute::Format(FormatOperation::Native(_))
                )
                | (Self::HashLength, OperationRoute::Collection(_))
                | (Self::VectorIndex | Self::SliceIndex, OperationRoute::Collection(_))
                | (
                    Self::VectorMembership | Self::HashMembership | Self::BorrowedHashMembership,
                    OperationRoute::Membership(_)
                )
                | (Self::ValueCall, OperationRoute::Call(CallOperation::Dynamic { .. }))
                | (
                    Self::GenericCallback,
                    OperationRoute::Call(CallOperation::Dynamic { .. })
                )
                | (
                    Self::RustCall
                        | Self::SourceCall
                        | Self::GenericSourceCall
                        | Self::SourceReceiverCall
                        | Self::SourceReceiverSlots
                        | Self::SourceDefaultCall,
                    OperationRoute::Call(CallOperation::Declared(_))
                )
                | (Self::ClosureBinding, OperationRoute::Closure(_))
                | (Self::ClosureScalar, OperationRoute::Format(FormatOperation::Native(_)))
                | (
                    Self::FormatText | Self::DeferredDefault | Self::RaceArmFormat,
                    OperationRoute::Format(FormatOperation::Text)
                )
        )
    }

    /// Resolve the fixture's lifted owner by its published helper identity.
    pub(super) fn matches_owner(&self, name: &str) -> bool {
        match self {
            Self::ClosureScalar => name.starts_with("__incan_closure_") && name.contains("formatted_evaluator_s"),
            Self::GenericCallback => name.contains("invoke_layout_check_named_"),
            _ => name.ends_with(self.owner_suffix()),
        }
    }
}
