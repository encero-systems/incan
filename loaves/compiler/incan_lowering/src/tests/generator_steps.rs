//! A generator's private step runs on its consumer's thread and never grants its captured list loan thread access.

use incan_mir_plan_native::{ListLeaf, Local, PlanType, place, source_span};
use incan_semantics_core::body_ir::BodyIrModule;

use crate::closure_lifting::step_callable;
use crate::frame::{read_place, value_type};
use crate::lent_lists::lent_list_type;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// A later clause's list loan stays in a thread-local Fn environment, with no Send/Sync assertion and no list copy.
/// A capture-free step still uses a function pointer and an ordinary owned scalar keeps its shared callable.
#[test]
fn a_generator_step_keeps_its_lent_list_on_the_consumers_thread() -> Result<(), String> {
    let span = source_span("generator_steps.incn", 1, 1);
    let module = BodyIrModule::declarations_only("generator_steps".into());
    let result = PlanType::Generator(ListLeaf::Int, 0);
    let signature = vec![PlanType::Int, result.clone()];
    let loan = lent_list_type(&PlanType::Int);
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, std::sync::Arc::default()),
        SyntheticFrame {
            locals: vec![
                Local {
                    ty: PlanType::Unit,
                    span: span.clone(),
                },
                Local {
                    ty: loan.clone(),
                    span: span.clone(),
                },
                Local {
                    ty: PlanType::Int,
                    span: span.clone(),
                },
            ],
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: "generator_steps".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "generator_steps".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(&span);
    for (name, captures, operands, expected) in [
        ("empty", vec![], vec![], PlanType::FunctionPointer(signature.clone())),
        (
            "owned",
            vec![PlanType::Int],
            vec![read_place(place(2, &span), false, &span)],
            PlanType::Closure(signature.clone()),
        ),
        (
            "lent",
            vec![loan],
            vec![read_place(place(1, &span), false, &span)],
            PlanType::NativeClosure(signature.clone(), false, false),
        ),
    ] {
        let step = step_callable(
            &mut builder,
            name,
            PlanType::Int,
            result.clone(),
            &captures,
            operands,
            &span,
        );
        let callable = value_type(&builder, &step.operand)?;
        assert_eq!(callable, expected);
        let chain = crate::generator_expressions::chain_declaration(
            PlanType::Int,
            callable,
            result.clone(),
            result.clone(),
            &span,
        )?;
        assert_eq!(chain.return_type, result);
    }
    assert!(!crate::closures::borrowed_capture(&PlanType::RawPointer(
        false,
        vec![PlanType::Int]
    )));
    assert!(
        builder.externals.is_empty(),
        "constructing the step must not copy its list"
    );
    Ok(())
}
