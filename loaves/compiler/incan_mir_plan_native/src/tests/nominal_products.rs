//! Keyed plan products name models and enums by declaration identity, never by a position in the unit's tables.

use super::support::{block, literal, local, place_at, returning};
use crate::body::{
    Callee, CalleeKind, Constant, Operand, OperandKind, Parameter, Projection, Terminator, TerminatorKind, Unwind,
};
use crate::nominal::{
    NominalKind, NominalReference, ProductNominal, UnitNominals, describe_nominals, resolve_nominals, unit_nominals,
};
use crate::plan::{ExternalFunction, Function};
use crate::records::function::{decode_product, encode_product, product_identities, product_nominals};
use crate::records::lowering_events::{EventReference, LoweringEvent, decode_lowering_event, encode_lowering_event};
use crate::types::{ListLeaf, PlanType, SourceSpan, source_span};
use crate::unit_cells::{BEGIN_MODULE_INITIALIZATION, named_cells};

/// A product captured with `Point` at model 0 binds to model 1 after an unrelated model is declared before it.
///
/// The unrelated declaration also moves `Point`'s source position, which its native carrier name encodes; the
/// product retains neither, so the restored function takes the name `Point` now has.
#[test]
fn product_survives_an_unrelated_declaration() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let before = unit(vec![point("v1")], vec![shape("v1")], &["Point_0_37"], &["Shape_39_75"]);
    let (captured, captured_runtime) = point_function(0, 0, "Point_0_37", "Shape_39_75", &span);
    let product = keyed_product(&captured, &captured_runtime, &before)?;
    assert!(product_identities(&product)? == [point("v1"), shape("v1")]);
    assert!(
        !product
            .windows(b"Point_0_37".len())
            .any(|window| window == b"Point_0_37"),
        "the product retained a position-dependent native name"
    );
    // The unrelated declarations shift both named declarations' positions; the product bytes do not depend on them.
    let after = unit(
        vec![line_model(), point("v1")],
        vec![color(), shape("v1")],
        &["Line_0_20", "Point_22_59"],
        &["Color_61_90", "Shape_92_128"],
    );
    let (moved, moved_runtime) = point_function(1, 1, "Point_22_59", "Shape_92_128", &span);
    assert!(keyed_product(&moved, &moved_runtime, &after)? == product);
    let references = resolve_nominals(&product_identities(&product)?, &after)
        .ok_or("an unrelated declaration made a reused product miss")?;
    assert!(references == [model_at(1, "Point_22_59"), enum_at(1, "Shape_92_128")]);
    let (restored, restored_runtime) = decode_product(&product, &references)?;
    assert!(
        restored == moved,
        "the reused product kept its producing unit's positions or names"
    );
    assert!(restored_runtime == moved_runtime);
    Ok(())
}

/// Changing or removing a declaration the product names refuses its reuse; an unnamed one does not.
#[test]
fn changed_declaration_makes_the_product_a_miss() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let before = unit(vec![point("v1")], vec![shape("v1")], &["Point"], &["Shape"]);
    let (captured, captured_runtime) = point_function(0, 0, "Point", "Shape", &span);
    let identities = product_identities(&keyed_product(&captured, &captured_runtime, &before)?)?;
    let changed = unit(
        vec![line_model(), point("v2")],
        vec![shape("v1")],
        &["Line", "Point"],
        &["Shape"],
    );
    assert!(
        resolve_nominals(&identities, &changed).is_none(),
        "a changed model declaration was reused"
    );
    let changed_enum = unit(vec![point("v1")], vec![shape("v2")], &["Point"], &["Shape"]);
    assert!(
        resolve_nominals(&identities, &changed_enum).is_none(),
        "a changed enum declaration was reused"
    );
    let removed = unit(vec![line_model()], vec![shape("v1")], &["Line"], &["Shape"]);
    assert!(
        resolve_nominals(&identities, &removed).is_none(),
        "a removed declaration was reused"
    );
    let unrelated = unit(
        vec![point("v1"), line_model()],
        vec![shape("v1"), color()],
        &["Point", "Line"],
        &["Shape", "Color"],
    );
    assert!(resolve_nominals(&identities, &unrelated) == Some(vec![model_at(0, "Point"), enum_at(0, "Shape")]));
    Ok(())
}

/// A product cannot retain a model position the caller did not name by declaration identity.
#[test]
fn product_refuses_a_nominal_without_an_identity() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let (captured, captured_runtime) = point_function(0, 0, "Point", "Shape", &span);
    match encode_product(&captured, &captured_runtime, &[point("v1")], &[]) {
        Ok(_) => Err("a product retained an enum position without its declaration identity".to_owned()),
        Err(message) => {
            assert!(message.contains("without a declaration identity"), "{message}");
            Ok(())
        }
    }
}

/// A call that formats a value through rustc's Debug or Display implementation keeps its carrier type: a model's
/// carrier is named by declaration, so the restored call formats the model at the position it has now.
#[test]
fn product_keeps_a_formatted_value_call() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let before = unit(vec![point("v1")], vec![shape("v1")], &["Point_0_37"], &["Shape_39_75"]);
    let captured = formatting_function(0, "Point_0_37", &span);
    let product = keyed_product(&captured, &[], &before)?;
    let after = unit(
        vec![line_model(), point("v1")],
        vec![shape("v1")],
        &["Line_0_20", "Point_22_59"],
        &["Shape_92_128"],
    );
    let references = resolve_nominals(&product_identities(&product)?, &after)
        .ok_or("an unrelated declaration made a formatting product miss")?;
    let (restored, _) = decode_product(&product, &references)?;
    assert!(
        restored == formatting_function(1, "Point_22_59", &span),
        "a formatted value call did not restore at the model's current position"
    );
    Ok(())
}

/// A function that formats a `Point` reference with Display, then a string with Debug.
fn formatting_function(model_position: i64, point_name: &str, span: &SourceSpan) -> Function {
    let format = |ty: PlanType, debug: bool, target: i64| Terminator {
        kind: TerminatorKind::Call(
            Callee {
                kind: CalleeKind::FormatValue(ty, debug),
                span: span.clone(),
            },
            Vec::new(),
            place_at(0, Projection::Whole, span),
            target,
            Unwind::Continue,
        ),
        span: span.clone(),
    };
    Function::new(
        "show".to_owned(),
        Vec::new(),
        PlanType::Unit,
        vec![local(PlanType::String, span)],
        vec![
            block(
                Vec::new(),
                format(PlanType::ModelRef(model_position, point_name.to_owned()), false, 1),
                span,
            ),
            block(Vec::new(), format(PlanType::String, true, 2), span),
            block(Vec::new(), returning(span), span),
        ],
        span.clone(),
    )
}

/// A product that reads, writes, forces or calls a method on module storage names each cell by its declaration: a cell
/// another module's new static moves restores at its new slot, and a changed or removed cell makes the product a miss.
#[test]
fn product_names_static_cells_by_declaration() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let before =
        unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![cell("app::first", "v1"), cell("app::counter", "v1")]);
    let captured = static_function(1, &span);
    let references = product_nominals(&captured, &[], &[])?;
    let product = encode_product(&captured, &[], &describe_nominals(&references, &before)?, &[])?;
    let identities = product_identities(&product)?;
    let moved = unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![
        cell("lib::moved", "v1"),
        cell("app::first", "v1"),
        cell("app::counter", "v1"),
    ]);
    let resolved =
        resolve_nominals(&identities, &moved).ok_or("a static moved by another declaration made the product miss")?;
    let (restored, _) = decode_product(&product, &resolved)?;
    assert!(
        restored == static_function(2, &span),
        "a static cell did not restore at its current slot"
    );
    let changed =
        unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![cell("app::first", "v1"), cell("app::counter", "v2")]);
    assert!(
        resolve_nominals(&identities, &changed).is_none(),
        "a changed static cell was reused"
    );
    let removed = unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![cell("app::first", "v1")]);
    assert!(
        resolve_nominals(&identities, &removed).is_none(),
        "a removed static cell was reused"
    );
    Ok(())
}

/// A scalar cell is read, written and initialized through unit-keyed runtime calls whose second argument is its slot.
/// The product names that cell by its static, so a reused reader and a relowered writer address one cell after a
/// static is added to or removed from an earlier module.
#[test]
fn a_unit_keyed_runtime_call_names_its_cell_by_declaration() -> Result<(), String> {
    let span = source_span("nominal_products.incn", 3, 1);
    let before =
        unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![cell("app::first", "v1"), cell("app::counter", "v1")]);
    let captured = unit_cell_function(1, &span);
    let product = keyed_product(&captured, &[], &before)?;
    let identities = product_identities(&product)?;
    let added = unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![
        cell("lib::added", "v1"),
        cell("app::first", "v1"),
        cell("app::counter", "v1"),
    ]);
    let removed = unit(Vec::new(), Vec::new(), &[], &[]).with_statics(vec![cell("app::counter", "v1")]);
    for (table, slot) in [(&added, 2), (&removed, 0)] {
        let resolved = resolve_nominals(&identities, table).ok_or("a moved static cell made the product miss")?;
        let (restored, _) = decode_product(&product, &resolved)?;
        assert!(
            restored == unit_cell_function(slot, &span),
            "a unit-keyed call kept its captured slot instead of its static's current slot"
        );
    }
    Ok(())
}

/// Native code spells every static cell a function names as a literal slot, so native reuse reads those slots: the
/// static callee kinds and the unit-keyed runtime calls, never a callable registration's digest key.
#[test]
fn a_function_names_the_slots_of_its_static_cells() {
    let span = source_span("nominal_products.incn", 3, 1);
    assert!(named_cells(&static_function(2, &span)) == [2, 2, 2, 2]);
    assert!(named_cells(&unit_cell_function(5, &span)) == [5, 5, 5]);
    assert!(named_cells(&unit_cell_function(-9, &span)).is_empty());
    let (unrelated, _) = point_function(0, 0, "Point", "Shape", &span);
    assert!(named_cells(&unrelated).is_empty());
}

/// A lowering event names the static cells its product binds, beside its models and enums, so a module page that
/// restores the product reads the event back.
#[test]
fn a_lowering_event_names_static_cells() -> Result<(), String> {
    let event = LoweringEvent {
        identity: "app::count".to_owned(),
        key: "key".to_owned(),
        function: "count".to_owned(),
        product: vec![1, 2, 3],
        references: vec![
            EventReference {
                kind: "model".to_owned(),
                index: 0,
                name: "Point".to_owned(),
            },
            EventReference {
                kind: "static".to_owned(),
                index: 2,
                name: String::new(),
            },
        ],
        ..LoweringEvent::default()
    };
    assert!(decode_lowering_event(&encode_lowering_event(&event)?)? == event);
    Ok(())
}

/// One static cell declaration at one checked meaning.
fn cell(identity: &str, version: &str) -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Static,
        identity: format!("static:{identity}"),
        digest: format!("{identity}-{version}"),
    }
}

/// A function that loads, stores, forces and pushes to static slot `slot`.
fn static_function(slot: i64, span: &SourceSpan) -> Function {
    let call = |kind: CalleeKind, target: i64| Terminator {
        kind: TerminatorKind::Call(
            Callee {
                kind,
                span: span.clone(),
            },
            Vec::new(),
            place_at(0, Projection::Whole, span),
            target,
            Unwind::Continue,
        ),
        span: span.clone(),
    };
    Function::new(
        "count".to_owned(),
        Vec::new(),
        PlanType::Unit,
        vec![local(PlanType::Int, span)],
        vec![
            block(Vec::new(), call(CalleeKind::StaticLoad(slot), 1), span),
            block(Vec::new(), call(CalleeKind::StaticStore(slot), 2), span),
            block(Vec::new(), call(CalleeKind::StaticForce(slot), 3), span),
            block(
                Vec::new(),
                call(CalleeKind::StaticMethod(slot, "push".to_owned()), 4),
                span,
            ),
            block(Vec::new(), returning(span), span),
        ],
        span.clone(),
    )
}

/// A function that initializes, reads and writes the cell at unit slot `slot` through the unit-keyed runtime calls.
fn unit_cell_function(slot: i64, span: &SourceSpan) -> Function {
    let unit_id = || Operand {
        kind: OperandKind::Literal(Constant::Numeric("0".to_owned(), PlanType::U64)),
        span: span.clone(),
    };
    let call = |path: &str, mut arguments: Vec<Operand>, target: i64| {
        arguments.insert(0, unit_id());
        Terminator {
            kind: TerminatorKind::Call(
                Callee {
                    kind: CalleeKind::External(path.to_owned()),
                    span: span.clone(),
                },
                arguments,
                place_at(0, Projection::Whole, span),
                target,
                Unwind::Continue,
            ),
            span: span.clone(),
        }
    };
    let read = "incan_native_runtime::read_static_int_in_unit";
    let write = "incan_native_runtime::write_static_int_in_unit";
    Function::new(
        "count".to_owned(),
        Vec::new(),
        PlanType::Unit,
        vec![local(PlanType::Int, span)],
        vec![
            block(
                Vec::new(),
                call(BEGIN_MODULE_INITIALIZATION, vec![literal(slot, span)], 1),
                span,
            ),
            block(
                Vec::new(),
                call(read, vec![literal(slot, span), literal(0, span)], 2),
                span,
            ),
            block(
                Vec::new(),
                call(write, vec![literal(slot, span), literal(7, span)], 3),
                span,
            ),
            block(Vec::new(), returning(span), span),
        ],
        span.clone(),
    )
}

/// Capture a product the way lowering does: name every referenced position, then encode.
fn keyed_product(function: &Function, runtime: &[ExternalFunction], unit: &UnitNominals) -> Result<Vec<u8>, String> {
    let references = product_nominals(function, runtime, &[])?;
    encode_product(function, runtime, &describe_nominals(&references, unit)?, &[])
}

/// A function over `Point` and `Shape` at the given positions, with a runtime signature that also names `Point`.
fn point_function(
    model_position: i64,
    enum_position: i64,
    point_name: &str,
    shape_name: &str,
    span: &SourceSpan,
) -> (Function, Vec<ExternalFunction>) {
    let point_type = PlanType::Model(model_position, point_name.to_owned());
    let shape_type = PlanType::Enum(enum_position, shape_name.to_owned());
    let function = Function::new(
        "describe".to_owned(),
        vec![
            Parameter {
                name: "point".to_owned(),
                ty: point_type.clone(),
                span: span.clone(),
            },
            Parameter {
                name: "shape".to_owned(),
                ty: shape_type.clone(),
                span: span.clone(),
            },
        ],
        PlanType::Unit,
        vec![
            local(PlanType::Unit, span),
            local(point_type, span),
            local(shape_type, span),
            local(
                PlanType::List(ListLeaf::Model(model_position, point_name.to_owned()), 1),
                span,
            ),
        ],
        vec![block(Vec::new(), returning(span), span)],
        span.clone(),
    );
    let runtime = vec![ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_std_primitives::inspect".to_owned(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::ModelRef(model_position, point_name.to_owned())],
        return_type: PlanType::String,
        span: span.clone(),
    }];
    (function, runtime)
}

/// Describe unit tables from declarations and their native names.
fn unit(
    models: Vec<ProductNominal>,
    enums: Vec<ProductNominal>,
    model_names: &[&str],
    enum_names: &[&str],
) -> UnitNominals {
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    unit_nominals(models, enums, owned(model_names), owned(enum_names))
}

/// The `Point` model declaration at one checked meaning.
fn point(version: &str) -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Model,
        identity: "model:app::Point".to_owned(),
        digest: format!("point-{version}"),
    }
}

/// The `Shape` enum declaration at one checked meaning.
fn shape(version: &str) -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Enum,
        identity: "enum:app::Shape".to_owned(),
        digest: format!("shape-{version}"),
    }
}

/// An unrelated model declaration.
fn line_model() -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Model,
        identity: "model:app::Line".to_owned(),
        digest: "line-v1".to_owned(),
    }
}

/// An unrelated enum declaration.
fn color() -> ProductNominal {
    ProductNominal {
        kind: NominalKind::Enum,
        identity: "enum:app::Color".to_owned(),
        digest: "color-v1".to_owned(),
    }
}

/// The current unit's model at one position.
fn model_at(index: i64, name: &str) -> NominalReference {
    NominalReference {
        kind: NominalKind::Model,
        index,
        name: name.to_owned(),
    }
}

/// The current unit's enum at one position.
fn enum_at(index: i64, name: &str) -> NominalReference {
    NominalReference {
        kind: NominalKind::Enum,
        index,
        name: name.to_owned(),
    }
}
