//! The open body of a generic method clones the value that its receiver lends.

use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, Local, PlanType, Projection, RvalueKind, StatementKind, TerminatorKind, source_span,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, LocalId, Operand, OwnershipFact, Place as SourcePlace,
};

use crate::derived_methods::lower_derived_clone;
use crate::native_type_identity::ConstructorIndex;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// `return self.clone()` calls the value's own `Clone`, for a type parameter and for a generic model over one. A copy
/// of the loan would store a reference where the result needs the value.
#[test]
fn a_lent_open_value_is_cloned_and_not_its_loan() -> Result<(), String> {
    let span = source_span("open_clones.incn", 1, 1);
    let parameter = PlanType::Parameter(0, "T".into());
    for value in [
        PlanType::Applied("crate::Queue".into(), vec![parameter.clone()]),
        parameter,
    ] {
        let lent = PlanType::ScalarRef(vec![value.clone()]);
        let module = BodyIrModule::declarations_only("open_clones".into());
        let mut builder = synthetic_builder(
            synthetic_program_context(&module, Arc::new(ConstructorIndex::default())),
            SyntheticFrame {
                locals: [PlanType::Unit, lent, value.clone()]
                    .into_iter()
                    .map(|ty| Local { ty, span: span.clone() })
                    .collect(),
                parameter_count: 1,
                file: span.file.to_string(),
                module_identity: "open_clones".into(),
                unions: Vec::new(),
                intrinsics: Vec::new(),
                name: "open_clones".into(),
                owned: Vec::new(),
            },
        );
        builder.new_block(&span);
        let receiver = Operand::place(SourcePlace::from_local(LocalId(0)), OwnershipFact::Borrow, false);
        let result = Some(SourcePlace::from_local(LocalId(1)));
        lower_derived_clone(&mut builder, &[ArgumentElement::One(receiver)], &result, &span)?;

        let borrowed = builder.blocks.iter().flat_map(|block| &block.statements).any(|statement| {
            matches!(&statement.kind, StatementKind::Assign(_, source)
                if matches!(&source.kind, RvalueKind::Borrow(place) if place.projection == Projection::Deref(value.clone())))
        });
        assert!(borrowed, "{value:?} is not read through its loan");
        let cloned = builder.blocks.iter().any(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                if matches!(&callee.kind, CalleeKind::Instantiated(path, types)
                    if path.ends_with("::Clone::clone") && *types == [value.clone()]))
        });
        assert!(cloned, "{value:?} is not cloned");
    }
    Ok(())
}
