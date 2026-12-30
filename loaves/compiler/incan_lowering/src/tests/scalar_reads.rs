//! Borrowed scalar frame storage reads its value while logical reference values retain their native carrier.

use std::sync::Arc;

use incan_mir_plan_native::{Constant, Local, OperandKind, Place, PlanType, Projection, RvalueKind, source_span};
use incan_semantics_core::body_ir::{
    BinOp, BodyIrModule, LocalId, Operand, OwnershipFact, Place as SourcePlace, Rvalue,
};

use crate::operators::scalar_rvalue;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

use crate::scalar_reads::scalar_storage_place;

/// Numeric, Boolean and unit reads dereference the original slot without a clone or temporary slot.
#[test]
fn borrowed_scalar_storage_reads_the_same_place() -> Result<(), String> {
    let span = source_span("scalar_reads.incn", 3, 7);
    let source = Place {
        local: 0,
        projection: Projection::Whole,
        span: span.clone(),
    };
    let references: Vec<i64> = Vec::new();
    for ty in [
        PlanType::Int,
        PlanType::Float,
        PlanType::I32,
        PlanType::U16,
        PlanType::Bool,
        PlanType::Unit,
        PlanType::Decimal,
    ] {
        for storage in [
            PlanType::ScalarRef(vec![ty.clone()]),
            PlanType::ScalarMutRef(vec![ty.clone()]),
        ] {
            let locals = vec![Local {
                ty: storage,
                span: span.clone(),
            }];
            let expected = Place {
                local: 0,
                projection: Projection::Deref(ty.clone()),
                span: span.clone(),
            };
            assert!(scalar_storage_place(&locals, &references, source.clone())? == expected);
            assert!(scalar_storage_place(&locals, &[0], source.clone())? == source);
        }
    }
    unit_comparisons_read_borrowed_values()?;
    Ok(())
}

/// Already dereferenced exclusive storage and logical reference fields keep their complete checked paths.
#[test]
fn scalar_reads_preserve_existing_projections_and_other_carriers() -> Result<(), String> {
    let span = source_span("scalar_reads.incn", 4, 2);
    let source = Place {
        local: 0,
        projection: Projection::Whole,
        span: span.clone(),
    };
    let references: Vec<i64> = Vec::new();
    let local = |ty: PlanType| Local { ty, span: span.clone() };
    for ty in [
        PlanType::Int,
        PlanType::StringRef,
        PlanType::ScalarRef(vec![PlanType::StringRef]),
        PlanType::ScalarMutRef(vec![PlanType::StringRef]),
    ] {
        assert!(scalar_storage_place(&[local(ty)], &references, source.clone())? == source);
    }
    let locals = vec![local(PlanType::ScalarMutRef(vec![PlanType::Int]))];
    let projected = Place {
        local: 0,
        projection: Projection::Deref(PlanType::Int),
        span: span.clone(),
    };
    assert!(scalar_storage_place(&locals, &references, projected.clone())? == projected);
    let field = Place {
        local: 0,
        projection: Projection::Field(1, PlanType::ScalarRef(vec![PlanType::Int])),
        span: span.clone(),
    };
    assert!(scalar_storage_place(&locals, &references, field.clone())? == field);
    let invalid: [Vec<PlanType>; 2] = [Vec::new(), vec![PlanType::Int, PlanType::Bool]];
    for elements in invalid {
        for storage in [
            PlanType::ScalarRef(elements.clone()),
            PlanType::ScalarMutRef(elements.clone()),
        ] {
            assert!(scalar_storage_place(&[local(storage)], &references, source.clone()).is_err());
        }
    }
    Ok(())
}

/// Direct, borrowed storage and shared logical reference operands use the same unit truth table, without a native
/// binary operation.
fn unit_comparisons_read_borrowed_values() -> Result<(), String> {
    let span = source_span("scalar_reads.incn", 5, 1);
    let module = BodyIrModule::declarations_only("scalar_reads".into());
    for storage in [
        PlanType::Unit,
        PlanType::ScalarRef(vec![PlanType::Unit]),
        PlanType::ScalarMutRef(vec![PlanType::Unit]),
    ] {
        let logical_reference = matches!(storage, PlanType::ScalarRef(_));
        let mut builder = synthetic_builder(
            synthetic_program_context(&module, Arc::default()),
            SyntheticFrame {
                locals: vec![
                    Local {
                        ty: PlanType::Unit,
                        span: span.clone(),
                    },
                    Local {
                        ty: storage,
                        span: span.clone(),
                    },
                ],
                parameter_count: 1,
                file: "scalar_reads.incn".into(),
                module_identity: "scalar_reads".into(),
                unions: Vec::new(),
                intrinsics: Vec::new(),
                name: "compare_unit".into(),
                owned: Vec::new(),
            },
        );
        if logical_reference {
            builder.reference_values.push(1);
        }
        let _ = builder.new_block(&span);
        for (operator, expected) in [
            (BinOp::Eq, true),
            (BinOp::Ne, false),
            (BinOp::Lt, false),
            (BinOp::Le, true),
            (BinOp::Gt, false),
            (BinOp::Ge, true),
            (BinOp::Is, true),
            (BinOp::IsNot, false),
        ] {
            let operand = Operand::place(SourcePlace::from_local(LocalId(0)), OwnershipFact::Borrow, false);
            let value = Rvalue::BinaryOp(operator, operand.clone(), operand);
            let lowered = scalar_rvalue(&module, &mut builder, &value, &PlanType::Bool, &span)?;
            assert!(matches!(lowered, RvalueKind::Use(value)
                if value.kind == OperandKind::Literal(Constant::Bool(expected))));
        }
    }
    Ok(())
}
