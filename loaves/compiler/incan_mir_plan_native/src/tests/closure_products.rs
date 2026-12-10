//! A keyed product carries the closure frames its function's lowering lifted, and the calls into them.

use super::support::{assign_at, block, copy_at, empty_function, literal, local, place_at, returning};
use crate::body::{Callee, CalleeKind, Operand, Projection, RvalueKind, Terminator, TerminatorKind, Unwind};
use crate::nominal::{NominalKind, ProductNominal};
use crate::plan::Function;
use crate::records::function::{decode_frames, decode_product, encode_product, product_frame_names, product_nominals};
use crate::records::interface_parts::{decode_interface_module, encode_interface_module};
use crate::records::plan_function::LoweringDemands;
use crate::types::{PlanType, SourceSpan, source_span};
use crate::{ShapeDeclaration, StoredShape};

/// A caller, its lifted closure frame and the closure-object calls between them round-trip as one product.
#[test]
fn product_carries_lifted_closure_frames() -> Result<(), String> {
    let span = source_span("closures.incn", 3, 1);
    let signature = vec![PlanType::Int, PlanType::Int];
    let item_span = source_span("closures.incn", 5, 9);
    let item = Callee {
        kind: CalleeKind::Planned("__incan_closure_apply_0".to_owned()),
        span: item_span,
    };
    let caller = Function::new(
        "apply".to_owned(),
        Vec::new(),
        PlanType::Int,
        vec![
            local(PlanType::Int, &span),
            local(PlanType::Closure(signature.clone()), &span),
            local(PlanType::ClosureRef(signature.clone()), &span),
            local(PlanType::Int, &span),
            local(
                PlanType::FunctionItem("__incan_closure_apply_0".to_owned(), signature.clone()),
                &span,
            ),
        ],
        vec![
            block(
                vec![
                    assign_at(4, Projection::Whole, RvalueKind::FunctionItem(item), &span),
                    assign_at(
                        2,
                        Projection::Whole,
                        RvalueKind::ClosureObject(place_at(1, Projection::Whole, &span)),
                        &span,
                    ),
                ],
                call(
                    CalleeKind::CallClosure(signature),
                    vec![copy_at(2, Projection::Whole, &span), literal(20, &span)],
                    3,
                    1,
                    &span,
                ),
                &span,
            ),
            block(
                Vec::new(),
                call(
                    CalleeKind::ClosureBody("__incan_closure_apply_0".to_owned(), 0),
                    vec![literal(1, &span)],
                    0,
                    2,
                    &span,
                ),
                &span,
            ),
            block(Vec::new(), returning(&span), &span),
        ],
        span.clone(),
    );
    let frame = empty_function("__incan_closure_apply_0", PlanType::Int, &span);
    let frames = vec![frame];
    let references = product_nominals(&caller, &[], &frames)?;
    assert!(references.is_empty());
    let product = encode_product(&caller, &[], &[], &frames)?;
    let mut demands = LoweringDemands::new();
    let shared_demand = demands.encode(&[], &product)?;
    assert!(product_frame_names(&product)? == ["__incan_closure_apply_0"]);
    let (restored, _runtime) = decode_product(&product, &references)?;
    assert!(
        restored == caller,
        "the caller's closure calls did not survive its product"
    );
    let decoded = decode_frames(&product, &references)?;
    assert!(
        decoded == frames,
        "the lifted closure frame did not survive its product"
    );
    let mut exclusive = caller.clone();
    let callable = vec![PlanType::Int, PlanType::Int];
    exclusive.locals[1].ty = PlanType::ExclusiveClosure(callable.clone());
    exclusive.locals[2].ty = PlanType::ExclusiveClosureRef(callable.clone());
    let exclusive_layout = encode_product(&exclusive, &[], &[], &frames)?;
    assert_eq!(demands.encode(&[], &exclusive_layout)?, shared_demand);
    let TerminatorKind::Call(callee, _, _, _, _) = &mut exclusive.blocks[0].terminator.kind else {
        return Err("missing closure receiver call".to_owned());
    };
    callee.kind = CalleeKind::CallExclusiveClosure(callable);
    let encoded = encode_product(&exclusive, &[], &[], &frames)?;
    assert_ne!(encoded, product);
    assert_eq!(decode_product(&encoded, &references)?.0, exclusive);
    assert_eq!(demands.encode(&[], &encoded)?, shared_demand);
    Ok(())
}

/// Generated shape access and hashed iterator carriers can share a positioned module with ordinary functions.
#[test]
fn positioned_module_carries_generated_shape_and_hashed_iterator() -> Result<(), String> {
    let span = source_span("stores.incn", 3, 1);
    let ordinary = empty_function("ordinary", PlanType::Int, &span).into();
    let mut generated = empty_function("generated", PlanType::Int, &span);
    generated
        .locals
        .push(local(PlanType::HashedIterator(vec![PlanType::Int]), &span));
    let shape = StoredShape {
        root: ShapeDeclaration {
            name: "Item".into(),
            identity: Some(vec![1, 2, 3, 4, 5, 6]),
            renamed_from: vec!["OriginallyItem".into()],
            renamed_from_lifecycle: None,
            selector: Some("record@010203040506".into()),
            spelling: Some("record@010203040506".into()),
            fields: Vec::new(),
            variants: Vec::new(),
            identity_absence: None,
        },
        declarations: Vec::new(),
    };
    generated.blocks[0].terminator = call(
        CalleeKind::ShapeMetadata("Item".into(), 1, shape.into()),
        Vec::new(),
        0,
        1,
        &span,
    );
    generated.blocks.push(block(Vec::new(), returning(&span), &span));
    let carrier = ProductNominal {
        kind: NominalKind::Model,
        identity: "model:stored::ShapeInfo".into(),
        digest: "shape-info-current".into(),
    };
    let product = encode_product(&generated, &[], &[carrier], &[])?;
    let references = product_nominals(&generated, &[], &[])?;
    assert_eq!(decode_product(&product, &references)?.0, generated);

    let generated = generated.into();
    let retained = encode_interface_module(&[(0, &ordinary)])?;
    assert!(decode_interface_module(&retained)?.iter().eq([&ordinary]));
    let selected = encode_interface_module(&[(0, &ordinary), (1, &generated)])?;
    assert!(decode_interface_module(&selected)?.iter().eq([&ordinary, &generated]));
    Ok(())
}

/// A call that continues to `target`.
fn call(callee: CalleeKind, arguments: Vec<Operand>, destination: i64, target: i64, span: &SourceSpan) -> Terminator {
    Terminator {
        kind: TerminatorKind::Call(
            Callee {
                kind: callee,
                span: span.clone(),
            },
            arguments,
            place_at(destination, Projection::Whole, span),
            target,
            Unwind::Continue,
        ),
        span: span.clone(),
    }
}
