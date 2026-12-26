//! A body records the same declaration references whether this build lowered it or restored its product, so what a
//! module's plan holds does not depend on which of its neighbors the same build lowered.

use std::collections::BTreeSet;

use incan_mir_plan_native::{
    Callee, CalleeKind, Function, Local, NominalKind, PlanType, ProductNominal, TerminatorKind, Unwind, block, place,
    source_span, unit_nominals,
};

use crate::nominal_records::encode_named_scalar;
use crate::scalar_store::{event_reference, publish_record, retained_scalar, scalar_inputs};

const ARGUMENTS: &str = "__incan_carrier_model_3_617070_9_417267756d656e7473";
const FIELD_INFO: &str = "__incan_carrier_model_10_7072696d697469766573_9_4669656c64496e666f";

/// A described model of the unit's table.
fn model(identity: &str) -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Model,
        identity: identity.to_owned(),
        digest: format!("sha256:{identity}"),
    }
}

/// `return Arguments.__fields__()`: the field metadata call names `Arguments` by its position alone, while its
/// output's type spells the native name of the metadata model.
fn field_metadata_reader() -> Function {
    let span = source_span("src/graph_task.incn", 3, 1);
    let output = PlanType::FrozenCollection("FrozenList".into(), vec![PlanType::Model(1, FIELD_INFO.into())]);
    let locals = vec![
        Local {
            ty: output.clone(),
            span: span.clone(),
        },
        Local {
            ty: output.clone(),
            span: span.clone(),
        },
    ];
    let call = TerminatorKind::Call(
        Callee {
            kind: CalleeKind::FieldMetadata(0, 1),
            span: span.clone(),
        },
        Vec::new(),
        place(1, &span),
        1,
        Unwind::Continue,
    );
    let blocks = vec![
        block(Vec::new(), call, &span),
        block(Vec::new(), TerminatorKind::Return, &span),
    ];
    Function::new("graph_task_spec".into(), Vec::new(), output, locals, blocks, span)
}

/// The references a lowered body's event records equal those its restored product records in a later build.
#[test]
fn a_lowered_and_a_restored_body_record_the_same_references() -> Result<(), String> {
    let directory = std::env::temp_dir().join(format!("incan-lowering-captured-references-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let directory = directory.to_string_lossy().into_owned();
    let span = source_span("src/graph_task.incn", 3, 1);
    let inputs = scalar_inputs("sha256:ab", "graph_task_spec", &span, false, "witness");
    let unit = unit_nominals(
        vec![model("model:app::Arguments"), model("model:primitives::FieldInfo")],
        Vec::new(),
        vec![ARGUMENTS.into(), FIELD_INFO.into()],
        Vec::new(),
    );
    let function = field_metadata_reader();

    let (lowered, encoded) = encode_named_scalar(&function, &[], &unit, &inputs, &[], &[], &[])?;
    publish_record(&directory, &inputs, &encoded)?;
    let (restored_function, _, restored, _, _) =
        retained_scalar(&directory, &inputs, &unit, &BTreeSet::new(), None, Some(&span), &[])
            .ok_or("the lowered product was not restored")?;
    let _ = std::fs::remove_dir_all(&directory);

    assert!(
        restored_function == function,
        "the restored product is another function"
    );
    let lowered: Vec<_> = lowered.iter().map(event_reference).collect();
    let restored: Vec<_> = restored.iter().map(event_reference).collect();
    let names = |references: &[incan_mir_plan_native::EventReference]| {
        references
            .iter()
            .map(|reference| (reference.kind.clone(), reference.index, reference.name.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&lowered), names(&restored));
    assert_eq!(
        names(&lowered),
        [
            ("model".into(), 1, FIELD_INFO.into()),
            ("model".into(), 0, ARGUMENTS.into())
        ]
    );
    Ok(())
}
