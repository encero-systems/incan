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
            spelling: Some(0),
            reaches: Vec::new(),
            fields: Vec::new(),
            variants: Vec::new(),
            identity_absence: None,
        },
        declarations: Vec::new(),
        spelling_graph: vec![crate::ShapeTextNode {
            key: "Item".into(),
            value: crate::ShapeText::Text("record@010203040506".into()),
        }],
    };
    qualify_shape_authority(&shape)?;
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

/// Shared payloads remain linear even when a spelling graph describes exponentially many paths.
fn qualify_shape_authority(source: &StoredShape) -> Result<(), String> {
    use crate::records::shape_authority::{decode_shape_authority, encode_shape_authority};
    use crate::shape_authority::{ShapeAuthority, ShapeAuthorityBuilder, ShapeReference};
    use crate::{ShapeText, ShapeTextNode, SharedShape};

    let source = SharedShape::from(source.clone());
    let mut builder = ShapeAuthorityBuilder::default();
    let reference = builder.admit(&source)?;
    assert_eq!(builder.admit(&source)?, reference);
    assert_eq!(builder.admit(&SharedShape::from((*source).clone()))?, reference);
    assert_eq!(builder.authority()?.nodes().len(), 1);
    assert_eq!(builder.authority()?.declarations().len(), 1);
    assert_eq!(builder.authority()?.selections().len(), 1);
    assert!(builder.authority()?.selections()[0].declarations.is_none());
    assert!(builder.authority()?.selections()[0].nodes.is_none());
    let encoded = encode_shape_authority(builder.authority()?)?;
    let authority = decode_shape_authority(&encoded)?;
    let first = authority.restore(reference)?;
    let again = authority.restore(reference)?;
    assert!(std::ptr::eq(&*first, &*again));
    assert_eq!(*first, *source);
    assert!(authority.restore(ShapeReference { digest: [0; 32] }).is_err());

    // Explicit accepted graph membership survives transport, including an unused unavailable node.
    let mut complete = (*source).clone();
    complete.spelling_graph.push(ShapeTextNode {
        key: "unused".into(),
        value: ShapeText::Unavailable,
    });
    let complete = SharedShape::from(complete);
    let complete_reference = builder.admit(&complete)?;
    assert_eq!(*builder.authority()?.restore(complete_reference)?, *complete);
    assert_eq!(builder.authority()?.nodes().len(), 2);
    assert_eq!(builder.authority()?.declarations().len(), 1);
    assert!(
        builder
            .authority()?
            .selections()
            .iter()
            .find(|selection| selection.digest == complete_reference.digest)
            .ok_or("missing complete selection")?
            .nodes
            .is_some()
    );

    let mut disconnected = (*source).clone();
    let mut extra = disconnected.root.clone();
    extra.name = "Disconnected".into();
    extra.selector = Some("unreached".into());
    disconnected.declarations.push(extra);
    let disconnected = SharedShape::from(disconnected);
    let disconnected_reference = builder.admit(&disconnected)?;
    assert!(
        builder
            .authority()?
            .selections()
            .iter()
            .find(|selection| selection.digest == disconnected_reference.digest)
            .ok_or("missing disconnected selection")?
            .declarations
            .is_some()
    );
    assert_eq!(*builder.authority()?.restore(disconnected_reference)?, *disconnected);

    // A valid but foreign authority cannot rebind the digest embedded in an unchanged function extent.
    let mut changed = authority.nodes().to_vec();
    changed[0].value = ShapeText::Text("other meaning".into());
    let foreign = ShapeAuthority::from_parts(
        changed,
        authority.declarations().to_vec(),
        authority.selections().to_vec(),
    )?;
    assert!(foreign.restore(reference).is_err());
    let mut invalid = authority.nodes().to_vec();
    invalid[0].value = ShapeText::Union(vec![99]);
    assert!(
        ShapeAuthority::from_parts(
            invalid,
            authority.declarations().to_vec(),
            authority.selections().to_vec()
        )
        .is_err()
    );
    let mut different_facts = (*source).clone();
    different_facts.root.renamed_from.push("AnotherHistory".into());
    let different_facts = SharedShape::from(different_facts);
    let different_reference = builder.admit(&different_facts)?;
    assert!(
        builder
            .authority()?
            .selections()
            .iter()
            .all(|selection| selection.declarations.is_some())
    );
    assert_eq!(*builder.authority()?.restore(reference)?, *source);
    assert_eq!(*builder.authority()?.restore(different_reference)?, *different_facts);
    let mut contradictory = (*source).clone();
    contradictory.spelling_graph[0].value = ShapeText::Text("conflicting keyed payload".into());
    assert!(builder.admit(&contradictory.into()).is_err());
    assert!(builder.authority().is_err());
    assert!(builder.finish().is_err());

    // Thirty binary levels describe over a billion leaves, while the file contains only thirty-one nodes.
    let mut exponential = (*source).clone();
    exponential.spelling_graph = (0..=30)
        .map(|level| ShapeTextNode {
            key: format!("level{level:02}"),
            value: if level == 30 {
                ShapeText::Text("int".into())
            } else {
                ShapeText::Sequence("tuple<".into(), ",".into(), ">".into(), vec![level + 1, level + 1])
            },
        })
        .collect();
    exponential.root.name = "Level0".into();
    exponential.root.selector = Some("type00".into());
    exponential.root.reaches = vec!["type01".into()];
    exponential.declarations = (1..=30)
        .map(|level| {
            let mut declaration = exponential.root.clone();
            declaration.name = format!("Level{level}");
            declaration.selector = Some(format!("type{level:02}"));
            declaration.spelling = Some(level);
            declaration.reaches = if level == 30 {
                Vec::new()
            } else {
                vec![format!("type{:02}", level + 1)]
            };
            declaration
        })
        .collect();
    let exponential = SharedShape::from(exponential);
    let mut linear = ShapeAuthorityBuilder::default();
    let selected = linear.admit(&exponential)?;
    for _ in 0..64 {
        assert_eq!(linear.admit(&exponential)?, selected);
    }
    let authority = linear.finish()?;
    assert_eq!(
        (
            authority.nodes().len(),
            authority.declarations().len(),
            authority.selections().len()
        ),
        (31, 31, 1)
    );
    assert!(authority.selections()[0].declarations.is_none() && authority.selections()[0].nodes.is_none());
    let encoded = encode_shape_authority(&authority)?;
    assert!(encoded.len() < 65_536);
    assert_eq!(*decode_shape_authority(&encoded)?.restore(selected)?, *exponential);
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
