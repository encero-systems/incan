//! A product that holds content of another declaration names it, and serves only while that content is current.

use std::sync::Arc;

use incan_mir_plan_native::encode_instance_request;
use incan_semantics_core::body_ir::{
    BinOp, Body, BodyIrModule, CallableParam, CallableParamDefault, Constant, DefaultComputation, FieldMetadata,
    LoafCallable, LocalId, MethodPartialDefaults, NewtypePredicate, NominalDeclaration, Operand, StaticDeclaration,
    StaticInitializer, ValidatedConstructor, ValueEnumBacking, ValueEnumDeclaration, ValueEnumVariantDeclaration,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType,
    IncanType, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace,
};

use super::bodies::empty_body;
use super::model_types::nominal;
use crate::declared_content::{DeclaredContent, HeldDefaults};
use crate::function_frames::FrameRequests;
use crate::program_context::{ProgramContext, synthetic_program_context};

/// Name a declaration of the test module that starts at `start`.
fn identity(name: &str, kind: SemanticSourceTargetKind, start: usize) -> CanonicalSymbolId {
    let span = HirSourceSpan::new(start, start + 10);
    CanonicalSymbolId::module_declaration(vec!["app".into()], name, kind, span)
}

/// A parameter that a caller can omit when `default` is given.
fn parameter(local: u32, default: Option<i64>) -> CallableParam {
    let span = HirSourceSpan::new(1, 2);
    let computed = |value| {
        CallableParamDefault::Source(Box::new(DefaultComputation {
            span,
            stmts: Vec::new(),
            result: Operand::Constant(Constant::Int(value)),
        }))
    };
    CallableParam {
        local: LocalId(local),
        name: format!("value{local}"),
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        kind: IncanCallableParamKind::Normal,
        span,
        default: default.map_or(CallableParamDefault::Required, computed),
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    }
}

/// A function of the test module at `start`, with one parameter per given default.
fn callable(name: &str, start: usize, defaults: &[Option<i64>]) -> Body {
    let mut body = empty_body(name);
    body.canonical = Some(identity(name, SemanticSourceTargetKind::Function, start));
    body.params = (0..)
        .zip(defaults)
        .map(|(local, value)| parameter(local, *value))
        .collect();
    body
}

/// The test module with these functions, and its program.
fn unit(bodies: Vec<Body>) -> (BodyIrModule, ProgramContext) {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = bodies;
    let mut program = synthetic_program_context(&module, Arc::default());
    program.body_indices = crate::body_index::body_index(&module);
    (module, program)
}

/// Complete a frame that takes what `take` takes, and return what its product stores beside its native input.
fn taken(
    (module, program): &(BodyIrModule, ProgramContext),
    take: impl FnOnce(&ProgramContext) -> Result<(), String>,
) -> Result<(Vec<Vec<u8>>, Option<String>), String> {
    let frame = program.lowering_frame();
    take(&frame)?;
    let requests = FrameRequests {
        taken: DeclaredContent::settle(module, &frame)?,
        ..FrameRequests::default()
    };
    let encoded = requests.encode(module, program)?;
    let restored = FrameRequests::restore(&encoded, module, program).ok_or("an unchanged unit refused its product")?;
    assert_eq!(
        restored, requests,
        "a restored product names other content than the one lowering made"
    );
    Ok((encoded, requests.taken.input()?))
}

/// Whether a later unit serves the stored rows.
fn serves((module, program): &(BodyIrModule, ProgramContext), encoded: &[Vec<u8>]) -> bool {
    FrameRequests::restore(encoded, module, program).is_some()
}

/// A caller that omits an argument follows its default through every edit, and no other default of the callee.
#[test]
fn an_omitted_argument_names_the_default_it_evaluates() -> Result<(), String> {
    let first = unit(vec![callable("shifted", 0, &[None, Some(1), Some(7)])]);
    let take = |frame: &ProgramContext| frame.take_default(&first.0.bodies[0], 1).map(drop);
    let (encoded, input) = taken(&first, take)?;
    assert_eq!(encoded.len(), 2);
    assert!(input.is_some());

    let moved = unit(vec![
        callable("before", 0, &[Some(5)]),
        callable("shifted", 400, &[None, Some(1), Some(7)]),
    ]);
    assert!(serves(&moved, &encoded), "moving the callee refused its caller");
    let take = |frame: &ProgramContext| frame.take_default(&moved.0.bodies[1], 1).map(drop);
    assert_eq!(
        taken(&moved, take)?.1,
        input,
        "moving the callee changed its caller's native input"
    );
    let other = unit(vec![callable("shifted", 0, &[None, Some(1), Some(8)])]);
    assert!(
        serves(&other, &encoded),
        "a default the caller supplies refused its product"
    );

    let mut inputs = vec![input];
    for value in [2, 3, 40] {
        let edited = unit(vec![callable("shifted", 0, &[None, Some(value), Some(7)])]);
        assert!(
            !serves(&edited, &encoded),
            "a product kept default 1 after an edit to {value}"
        );
        let take = |frame: &ProgramContext| frame.take_default(&edited.0.bodies[0], 1).map(drop);
        inputs.push(taken(&edited, take)?.1);
    }
    let distinct: std::collections::BTreeSet<_> = inputs.iter().collect();
    assert_eq!(
        distinct.len(),
        inputs.len(),
        "rustc would keep a frame whose default changed"
    );
    let removed = unit(vec![callable("shifted", 0, &[None, None, Some(7)])]);
    assert!(!serves(&removed, &encoded) && !serves(&unit(Vec::new()), &encoded));
    partial_bindings_are_independent_suppliers()?;
    repeated_takes_share_their_complete_work()?;
    Ok(())
}

/// A target default and two same-owner partial presets remain different suppliers even with one checked signature.
fn partial_unit(preset: i64) -> (BodyIrModule, ProgramContext) {
    // ---- One checked member owner and target ----
    let mut canonical = identity("Counter", SemanticSourceTargetKind::Class, 0);
    canonical.declaration_span = HirSourceSpan::new(0, 100);
    let mut target = callable("raised", 10, &[None, Some(1)]);
    let mut method = identity("raised", SemanticSourceTargetKind::Method, 10);
    method.namespace = SymbolNamespace::Member;
    target.canonical = Some(method.clone());
    let mut owner = nominal(canonical.clone(), "Counter", &[("Counter", &canonical)]);
    target.named_type_identities = owner.named_type_identities.clone();

    // ---- Independent same-signature preset bindings ----
    for (name, value) in [("hundred", preset), ("fixed", 50)] {
        let mut frame = target.declaration_view();
        frame.params[1].default = parameter(1, Some(value)).default;
        owner.method_partial_defaults.push(MethodPartialDefaults {
            name: name.into(),
            span: HirSourceSpan::new(30, 40),
            target: method.clone(),
            frame: Box::new(frame),
        });
    }
    let (mut module, _) = unit(vec![target]);
    module.nominal_declarations.push(owner);
    let mut program = synthetic_program_context(&module, Arc::default());
    program.body_indices = crate::body_index::body_index(&module);
    (module, program)
}

/// Record the original target or one precise partial binding, following the same take API as production dispatch.
fn take_partial(
    unit: &(BodyIrModule, ProgramContext),
    frame: &ProgramContext,
    partial: Option<usize>,
) -> Result<(), String> {
    match partial {
        None => frame.take_supplied_default(&unit.0, &unit.0.bodies[0], 1).map(drop),
        Some(slot) => {
            let owner = &unit.0.nominal_declarations[0];
            let preset = &owner.method_partial_defaults[slot];
            frame
                .take_partial_default(&unit.0, owner, &preset.name, &preset.frame, &preset.frame, 1)
                .map(drop)
        }
    }
}

/// Unchanged partial callers publish and restore products; editing one preset does not invalidate its siblings.
fn partial_bindings_are_independent_suppliers() -> Result<(), String> {
    let first = partial_unit(11);
    for selected in [None, Some(0), Some(1)] {
        let (encoded, input) = taken(&first, |frame| take_partial(&first, frame, selected))?;
        assert_eq!(encoded.len(), 2);
        assert_eq!(taken(&first, |frame| take_partial(&first, frame, selected))?.1, input);
        for value in [21, 31, 11] {
            let edited = partial_unit(value);
            let changes = selected == Some(0) && value != 11;
            assert_eq!(serves(&edited, &encoded), !changes);
            assert_eq!(
                taken(&edited, |frame| take_partial(&edited, frame, selected))?.1 != input,
                changes
            );
        }
    }
    assert_eq!(
        first.1.declared_content_work()?,
        [1, 3, 0, 0],
        "each immutable target/preset slot was judged more than once"
    );
    Ok(())
}

/// Source requests and payload fingerprints are shared across uses and caller frames, while distinct applications
/// and ambiguous actual suppliers never alias. Counts include settlement, encoding and unchanged-product restore.
fn repeated_takes_share_their_complete_work() -> Result<(), String> {
    // ---- Repeated ordinary takes across caller frames ----
    let ordinary = unit(vec![callable("shifted", 0, &[Some(1)])]);
    for _ in 0..3 {
        taken(&ordinary, |frame| {
            for _ in 0..4 {
                frame.take_supplied_default(&ordinary.0, &ordinary.0.bodies[0], 0)?;
            }
            Ok(())
        })?;
    }
    assert_eq!(ordinary.1.declared_content_work()?, [1, 1, 0, 0]);

    // ---- One source template and two concrete applications ----
    let mut body = callable("generic", 0, &[None, Some(1)]);
    body.type_parameters.push("T".into());
    body.params[0].ty = IncanType::TypeVar("T".into());
    let generic = unit(vec![body]);
    for application in [
        IncanPrimitiveType::Int,
        IncanPrimitiveType::Str,
        IncanPrimitiveType::Int,
    ] {
        let closed = crate::type_parameters::instantiate_declaration(
            &generic.0.bodies[0],
            &[IncanType::Primitive(application)],
            &[],
        )?;
        taken(&generic, |frame| {
            for _ in 0..4 {
                frame.take_supplied_default(&generic.0, &closed, 1)?;
            }
            Ok(())
        })?;
    }
    assert_eq!(
        generic.1.declared_content_work()?,
        [3, 3, 0, 0],
        "source and two complete applications need three witnesses"
    );

    // ---- An exact shared held owner has its own effective witness ----
    let held = HeldDefaults::new(&ordinary.0.bodies[0]);
    for _ in 0..3 {
        taken(&ordinary, |frame| frame.take_held_source(&held, 0).map(drop))?;
    }
    assert_eq!(
        ordinary.1.declared_content_work()?,
        [1, 2, 0, 0],
        "one exact retained held owner needs one additional effective witness"
    );

    // ---- Ambiguous occurrences retain both actual fingerprints and their use order ----
    let duplicate = unit(vec![callable("same", 0, &[Some(1)]), callable("same", 0, &[Some(2)])]);
    let frame = duplicate.1.lowering_frame();
    frame.take_supplied_default(&duplicate.0, &duplicate.0.bodies[0], 0)?;
    frame.take_supplied_default(&duplicate.0, &duplicate.0.bodies[1], 0)?;
    let content = DeclaredContent::settle(&duplicate.0, &frame)?;
    assert!(
        content.encode().is_err(),
        "duplicate source ordinals collapsed into one witness"
    );
    assert_eq!(duplicate.1.declared_content_work()?, [4, 4, 0, 0]);
    let swapped = unit(vec![callable("same", 0, &[Some(2)]), callable("same", 0, &[Some(1)])]);
    let frame = swapped.1.lowering_frame();
    frame.take_supplied_default(&swapped.0, &swapped.0.bodies[0], 0)?;
    frame.take_supplied_default(&swapped.0, &swapped.0.bodies[1], 0)?;
    assert_ne!(content.input()?, DeclaredContent::settle(&swapped.0, &frame)?.input()?);
    Ok(())
}

/// A frame that takes nothing stores nothing, so an edit to a default it never evaluates leaves it alone.
#[test]
fn a_frame_that_takes_nothing_names_nothing() -> Result<(), String> {
    let first = unit(vec![callable("shifted", 0, &[None, Some(1)])]);
    assert_eq!(taken(&first, |_| Ok(()))?, (Vec::new(), None));
    Ok(())
}

/// Content needs a ledger and a named supplier. Typed rows round-trip each fact, while malformed and obsolete rows
/// cannot authorize product reuse.
#[test]
fn content_without_a_record_is_refused() -> Result<(), String> {
    use crate::declared_content_records::{self as records, ContentRecord, ContentSupplierRecord};
    use internal_models_bindings::Value;
    use internal_models_native::crumb_rows::{ModelField, model_description, required_value};
    use internal_models_native::graph_crumb_fields::encode_graph_row;

    // ---- Only content recorded by its consuming frame can become a stored product ----
    let first = unit(vec![callable("shifted", 0, &[Some(1)])]);
    let outside = first.1.take_default(&first.0.bodies[0], 0);
    assert!(outside.is_err_and(|why| why.contains("outside the frame")));
    assert!(DeclaredContent::settle(&first.0, &first.1).is_err());

    let frame = first.1.lowering_frame();
    frame.take_default(&callable("elsewhere", 0, &[Some(1)]), 0)?;
    let content = DeclaredContent::settle(&first.0, &frame)?;
    assert!(content.encode().is_err());
    assert!(
        content.input()?.is_some(),
        "rustc's input lost content that has no name"
    );
    let row = encode_instance_request("incan.declared-content/1:unknown|0||x|app", &[], &[], false)?;
    assert!(!serves(&first, &[row]), "a row of an unknown kind was served");

    // ---- Each supplier fact and optional shape survives the typed envelope without delimiter interpretation ----
    for shaped in [false, true] {
        let supplier = || ContentSupplierRecord {
            kind: if shaped { "shape" } else { "default" }.into(),
            name: "app|module::Conf\nname".into(),
            closing: "closed|[int]\0".into(),
            slot: 7,
            witness: "proof|meaning".into(),
            // This codec transports the independent layout row; the behavioral shape case validates its contents.
            shape: shaped.then(|| vec![0, 255, 1, 128]),
        };
        let encoded = records::encode_supplier(supplier())?;
        assert_eq!(records::decode(&encoded)?, ContentRecord::Supplier(supplier()));
        assert!(records::decode(&encoded[..encoded.len() / 2]).is_err());
    }
    let encoded = records::encode_native("native|witness\0")?;
    assert_eq!(
        records::decode(&encoded)?,
        ContentRecord::Native("native|witness\0".into())
    );
    assert!(records::decode(&encoded[..encoded.len() / 2]).is_err());

    // ---- Unknown typed roots and malformed envelopes never become either known content contract ----
    let unknown = b"other_\0";
    let description = model_description(
        unknown,
        "incan.unknown-content/1",
        &[ModelField::new(b"proof_", "witness", "string")],
    );
    let encoded = encode_graph_row(
        unknown,
        &description,
        vec![required_value(b"proof_", Value::Text("witness".into()))],
    )?;
    for malformed in [encoded.as_slice(), &b"not a Crumb row"[..], &b"CRMB\x01\x00"[..], &[]] {
        assert!(records::decode(malformed).is_err());
    }

    // ---- The earlier packed layout is absent even with authentic, known supplier and native witnesses ----
    let (encoded, _) = taken(&first, |frame| frame.take_default(&first.0.bodies[0], 0).map(drop))?;
    let old = encoded
        .into_iter()
        .map(|row| {
            let declaration = match records::decode(&row)? {
                ContentRecord::Supplier(record) => format!(
                    "incan.declared-content/1:{}|{}|{}|{}|{}",
                    record.kind, record.slot, record.closing, record.witness, record.name
                ),
                ContentRecord::Native(native) => format!("incan.declared-native/1:{native}"),
            };
            encode_instance_request(&declaration, &[], &[], false)
        })
        .collect::<Result<Vec<_>, String>>()?;
    assert!(
        !serves(&first, &old),
        "an earlier packed content record authorized reuse"
    );
    Ok(())
}

/// Without checked lexical ownership, nested suppliers cannot publish products, but their exact content still
/// participates in rustc's input. Swapping the two declarations must change that input.
#[test]
fn a_shared_spelling_never_authenticates_the_wrong_declaration() -> Result<(), String> {
    let nested = |start, value| {
        let mut body = callable("inner", start, &[Some(value)]);
        if let Some(identity) = &mut body.canonical {
            identity.scope_discriminant = Some(ScopeDiscriminant(start));
        }
        body
    };
    let observe = |first, second| -> Result<_, String> {
        let (module, program) = unit(vec![nested(10, first), nested(90, second)]);
        let frame = program.lowering_frame();
        frame.take_default(&module.bodies[0], 0)?;
        frame.take_default(&module.bodies[1], 0)?;
        let content = DeclaredContent::settle(&module, &frame)?;
        assert!(
            content.encode().is_err(),
            "an unbound nested supplier published a product"
        );
        content.input()
    };
    let original = observe(1, 2)?;
    assert_ne!(original, observe(2, 1)?);
    assert_ne!(
        original,
        observe(3, 2)?,
        "the later unnamed take hid the edited first one"
    );
    assert_eq!(original, observe(1, 2)?);

    // A held frame from a different closing must not replace its actual take with a possible supplier's digest.
    let first = unit(vec![callable("shifted", 0, &[Some(1)])]);
    let mut inputs = Vec::new();
    for value in [2, 3, 1] {
        let frame = first.1.lowering_frame();
        frame.take_held_default(&callable("shifted", 0, &[Some(value)]), 0)?;
        let content = DeclaredContent::settle(&first.0, &frame)?;
        if value != 1 {
            assert!(content.encode().is_err());
        }
        inputs.push(content.input()?);
    }
    assert_ne!(inputs[0], inputs[1]);
    assert_ne!(inputs[1], inputs[2]);
    Ok(())
}

/// Held open-method declarations and compiled constant defaults use the same content admission as ordinary calls.
#[test]
fn held_and_compiled_defaults_follow_each_edit() -> Result<(), String> {
    let with = |value| {
        let body = callable("shifted", 0, &[Some(value)]);
        let (mut module, _) = unit(vec![body]);
        module.loaf_callables.push(LoafCallable {
            canonical: identity("compiled", SemanticSourceTargetKind::Function, 40),
            item: "compiled".into(),
            parameters: vec![IncanType::Primitive(IncanPrimitiveType::Int)],
            return_type: IncanType::Primitive(IncanPrimitiveType::Int),
            type_parameters: Vec::new(),
            native_type_arguments: Vec::new(),
            native_callable_parameters: Vec::new(),
            parameter_defaults: vec![parameter(0, Some(value)).default],
            declaration_frame: None,
        });
        let program = synthetic_program_context(&module, Arc::default());
        (module, program)
    };
    for constant in [false, true] {
        let first = with(1);
        let take = |frame: &ProgramContext, module: &BodyIrModule| {
            if constant {
                frame
                    .take_constant_default(module, &module.loaf_callables[0], 0)
                    .map(drop)
            } else {
                frame.take_held_default(&module.bodies[0], 0).map(drop)
            }
        };
        let (encoded, input) = taken(&first, |frame| take(frame, &first.0))?;
        if constant {
            for _ in 0..3 {
                taken(&first, |frame| take(frame, &first.0))?;
            }
            assert_eq!(first.1.declared_content_work()?, [0, 0, 1, 0]);
        }
        for value in [2, 3, 1] {
            let edited = with(value);
            assert_eq!(serves(&edited, &encoded), value == 1);
            assert_eq!(taken(&edited, |frame| take(frame, &edited.0))?.1 == input, value == 1);
        }
    }
    Ok(())
}

/// A closed generic call authenticates its source template without losing the exact native computation or reuse.
#[test]
fn a_closed_generic_default_keeps_its_template_witness() -> Result<(), String> {
    let with = |value| {
        let mut frame = callable("generic", 0, &[None, Some(value)]);
        frame.type_parameters.push("T".into());
        frame.params[0].ty = IncanType::TypeVar("T".into());
        unit(vec![frame])
    };
    let take = |unit: &(BodyIrModule, ProgramContext), frame: &ProgramContext| -> Result<(), String> {
        let closed = crate::type_parameters::instantiate_declaration(
            &unit.0.bodies[0],
            &[IncanType::Primitive(IncanPrimitiveType::Int)],
            &[],
        )?;
        frame.take_supplied_default(&unit.0, &closed, 1).map(drop)
    };
    let first = with(1);
    let (encoded, input) = taken(&first, |frame| take(&first, frame))?;
    assert_eq!(encoded.len(), 2);
    for value in [2, 3, 1] {
        let edited = with(value);
        assert_eq!(serves(&edited, &encoded), value == 1);
        assert_eq!(taken(&edited, |frame| take(&edited, frame))?.1 == input, value == 1);
    }
    let without_native = encoded[..encoded.len() - 1].to_vec();
    assert!(
        !serves(&first, &without_native),
        "an earlier row form was admitted without native content"
    );
    Ok(())
}

/// A value enum with these raw values.
fn level(values: &[i64]) -> ValueEnumDeclaration {
    let node = CompilerNodeId::declaration_span("app", 0, 10);
    ValueEnumDeclaration {
        direct_declaration_id: node.clone(),
        canonical: identity("Level", SemanticSourceTargetKind::Enum, 0),
        name: "Level".into(),
        backing: ValueEnumBacking::Int,
        variants: values
            .iter()
            .map(|value| ValueEnumVariantDeclaration {
                direct_declaration_id: node.clone(),
                canonical: identity("Low", SemanticSourceTargetKind::Variant, 0),
                name: "Low".into(),
                raw_value: Constant::Int(*value),
            })
            .collect(),
    }
}

/// Raw values, a static's first value, a field's supplier, a whole nominal and a stored shape each name themselves.
#[test]
fn every_other_kind_of_content_names_its_declaration() -> Result<(), String> {
    let with = |value: i64, field: Option<i64>| {
        let mut module = BodyIrModule::declarations_only("app".into());
        module.value_enum_declarations.push(level(&[value, 9]));
        module.static_declarations.push(StaticDeclaration {
            canonical: identity("counter", SemanticSourceTargetKind::Static, 20),
            ty: IncanType::Primitive(IncanPrimitiveType::Int),
            initial: StaticInitializer::Literal(Constant::Int(value)),
        });
        let owner = identity("Conf", SemanticSourceTargetKind::Model, 40);
        let mut conf = nominal(owner.clone(), "Conf", &[]);
        conf.fields = vec!["first".into()];
        conf.field_identities = vec![identity("first", SemanticSourceTargetKind::Field, 41)];
        conf.field_types = vec![IncanType::Primitive(IncanPrimitiveType::Int)];
        if field.is_some() {
            let mut defaults = callable("Conf", 40, &[field]);
            defaults.canonical = Some(owner);
            conf.field_default_body = Some(Box::new(defaults));
        }
        module.nominal_declarations.push(conf);
        let program = synthetic_program_context(&module, Arc::default());
        (module, program)
    };
    let first = with(1, None);
    type Take = fn(&ProgramContext) -> Result<(), String>;
    let takes: [(&str, Take, bool, bool); 4] = [
        ("raw values", |frame| frame.take_raw_values(0).map(drop), true, false),
        ("first value", |frame| frame.take_first_value(0).map(drop), true, false),
        (
            "field supplier",
            |frame| frame.take_field_supplier(0, 0).map(drop),
            false,
            true,
        ),
        ("nominal", |frame| frame.take_nominal(0).map(drop), false, true),
    ];
    for (kind, take, by_value, by_field) in takes {
        let (encoded, input) = taken(&first, take)?;
        for _ in 0..3 {
            taken(&first, take)?;
        }
        assert_eq!(encoded.len(), 2, "{kind}");
        for (edited, changes) in [
            (with(2, None), by_value),
            (with(3, None), by_value),
            (with(1, Some(5)), by_field),
            (with(1, None), false),
        ] {
            assert_eq!(serves(&edited, &encoded), !changes, "{kind}");
            assert_eq!(taken(&edited, take)?.1 != input, changes, "{kind}");
        }
    }
    // Without a declared default the derived one is used; a changed default of the same supplier is its own take.
    let supplied = with(1, Some(5));
    let (encoded, _) = taken(&supplied, takes[2].1)?;
    assert!(serves(&with(1, Some(6)), &encoded) && !serves(&first, &encoded));

    let int = IncanType::Primitive(IncanPrimitiveType::Int);
    let (encoded, input) = taken(&first, |frame| frame.take_shape(&first.0, &int).map(drop))?;
    assert!(encoded.len() == 2 && input.is_some() && serves(&with(2, Some(5)), &encoded));
    for _ in 0..3 {
        taken(&first, |frame| frame.take_shape(&first.0, &int).map(drop))?;
    }
    assert_eq!(first.1.declared_content_work()?, [0, 0, 0, 5]);
    Ok(())
}

/// Restoring a nominal spells out predicates and the validating constructor's required slots; shape consumers hold
/// the reflected fields. Each witness changes with the content it actually copies and returns to its first value.
#[test]
fn codecs_validating_constructors_and_shapes_follow_their_content() -> Result<(), String> {
    let with = |value: i64, aspect: &str| {
        let mut module = BodyIrModule::declarations_only("app".into());
        let owner = identity("Conf", SemanticSourceTargetKind::Model, 0);
        let mut conf = nominal(owner, "Conf", &[]);
        conf.fields = vec!["first".into()];
        conf.field_types = vec![IncanType::Primitive(IncanPrimitiveType::Int)];
        conf.field_identities = vec![identity("first", SemanticSourceTargetKind::Field, 1)];
        conf.reflection_metadata = Some(vec![FieldMetadata {
            name: "first".into(),
            record_identity: vec![1],
            record_canonical: true,
            renamed_from: Vec::new(),
            renamed_from_lifecycle: None,
            position: 0,
            default_is_empty: false,
            alias: Some(format!("field{}", if aspect == "shape" { value } else { 1 })),
            description: None,
            type_name: "int".into(),
            has_default: false,
        }]);
        conf.validated_constructor = Some(ValidatedConstructor {
            constructor: identity("new", SemanticSourceTargetKind::Method, 4),
            validator: identity(
                &format!("validate{}", if aspect == "validator" { value } else { 1 }),
                SemanticSourceTargetKind::Method,
                5,
            ),
            required_fields: if aspect != "required" || value == 1 {
                vec![0]
            } else {
                Vec::new()
            },
        });
        conf.newtype_predicates = Some(vec![NewtypePredicate {
            operation: BinOp::Gt,
            limit: Constant::Int(if aspect == "predicate" { value } else { 1 }),
            description: "positive".into(),
        }]);
        module.nominal_declarations.push(conf);
        let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
        let program = synthetic_program_context(&module, Arc::new(constructors));
        (module, program)
    };
    for aspect in ["predicate", "validator", "required", "shape"] {
        let shape = aspect == "shape";
        let take = |frame: &ProgramContext, module: &BodyIrModule| {
            if shape {
                frame.take_shape(module, &IncanType::Named("Conf".into())).map(drop)
            } else {
                frame.take_nominal(0).map(drop)
            }
        };
        let first = with(1, aspect);
        let (encoded, input) = taken(&first, |frame| take(frame, &first.0))?;
        for value in [2, 3, 1] {
            let edited = with(value, aspect);
            assert_eq!(serves(&edited, &encoded), value == 1, "shape={shape} value={value}");
            assert_eq!(taken(&edited, |frame| take(frame, &edited.0))?.1 == input, value == 1);
        }
    }
    compact_shape_graphs_keep_repeated_edges_and_recursive_ancestors()?;
    super::validated_content::constructors_record_only_their_consumed_contract()?;
    Ok(())
}

/// Every fact that a checked module declares, with what makes a frame current when it copies that fact.
///
/// A field added to one of these declarations does not compile here until its line says so. A fact that a frame copies
/// needs a kind in the ledger of declared content. A fact that only selects a callee, a type or a layout is named by
/// the frame's own checked body, by the product's nominal table, or by the type that rustc reads.
#[test]
fn every_declared_fact_says_how_its_readers_stay_current() {
    let module = BodyIrModule::declarations_only("app".into());
    let BodyIrModule {
        runtime_callable_bindings: _,  // joined to the native input as runtime bindings
        runtime_binding_scopes: _,     // joined with them
        decorated_bindings: _,         // read through the binding's storage; its initializer is a frame of its own
        entrypoint_effects: _,         // only the entry's own frame holds them
        program_entrypoints: _,        // selected by the invocation
        string_conversion_contract: _, // named by the input of the generated conversion root
        constant_declarations: _,      // the checker writes a constant's value into the body that reads it
        type_alias_declarations: _,    // expanded in the checked body
        enum_declarations: _,          // the nominal table and the native type
        loaf_callables,
        native_union_declarations: _, // the native type
        static_declarations,
        module_id: _,
        nominal_declarations,
        fieldless_enum_declarations: _, // the nominal table and the native type
        value_enum_declarations,
        trait_declarations: _,    // identities only
        trait_implementations: _, // the callee that the checked call selects
        published_callables: _,   // the published signature
        bodies,
        inherited_receiver_bodies: _, // copied whole; the copy's checked meaning is its input
    } = module;
    assert!(loaf_callables.is_empty() && static_declarations.is_empty() && nominal_declarations.is_empty());
    assert!(value_enum_declarations.is_empty() && bodies.is_empty());
    let Body {
        nominal_instantiation: _,
        trait_default_instantiation: _, // default closing
        type_parameters: _,
        named_type_identities: _, // default type bindings
        params: _,
        locals: _, // default computations and their referenced local types
        decl_id: _,
        direct_call_id: _,
        canonical: _,
        name: _,
        span: _, // declaration identity or geometry
        implements: _,
        return_type: _,
        callable_representation: _,
        checked_input_profile: _, // signature
        explicit_input_bindings: _,
        returned_view: _,
        param_locals: _, // caller's own checked body
        scopes: _,
        block: _,
        runtime_requirements: _,
        panic_facts: _, // declaration's own frame
        is_async: _,
        retired_rust_facade_wire: _,
        native_attributes: _, // declaration's own frame
    } = empty_body("roster");
    let _computation = |DefaultComputation {
                            span: _,
                            stmts: _,
                            result: _,
                        }| (); // Kind::Default
    let _variant = |ValueEnumVariantDeclaration {
                        direct_declaration_id: _,
                        canonical: _,
                        name: _,
                        raw_value: _, // Kind::RawValues
                    }| ();
    let CallableParam {
        local: _,
        name: _,
        ty: _,   // the signature
        kind: _, // the signature
        span: _,
        default: _,       // Kind::Default
        mutable: _,       // the signature
        native_owned: _,  // the signature
        native_vector: _, // the signature
        input_access: _,  // the signature
    } = parameter(0, None);
    let ValueEnumDeclaration {
        direct_declaration_id: _,
        canonical: _,
        name: _,    // part of the canonical name
        backing: _, // Kind::RawValues
        variants,   // Kind::RawValues
    } = level(&[1]);
    assert_eq!(variants.len(), 1);
    let _statics = |StaticDeclaration {
                        canonical: _,
                        ty: _,      // the native type
                        initial: _, // Kind::FirstValue; a computed value stays behind its storage
                    }| ();
    let _callables = |LoafCallable {
                          canonical: _,
                          item: _,                       // the callee
                          parameters: _,                 // the signature
                          return_type: _,                // the signature
                          type_parameters: _,            // the signature
                          native_type_arguments: _,      // the callee
                          native_callable_parameters: _, // the signature
                          parameter_defaults: _,         // Kind::Default
                          declaration_frame: _,          // Kind::Default
                      }| ();
    let _nominals = |NominalDeclaration {
                         linked_layout_witness: _,
                         record_package_identity: _, // Kind::Shape
                         record_identity_absence: _, // Kind::Shape
                         renamed_from: _,            // Kind::Shape
                         trait_adoptions: _,         // the callee that the checked call selects
                         native_item: _,             // the native type
                         class_inheritance: _,       // Kind::FieldSupplier
                         native_type_arguments: _,   // the native type
                         direct_declaration_id: _,
                         canonical: _,
                         name: _,                  // the native type
                         fields: _,                // the native type; Kind::Shape and Kind::Nominal
                         field_identities: _,      // the native type
                         field_types: _,           // the native type; Kind::Shape and Kind::Nominal
                         owned_callable_fields: _, // the native type
                         field_public: _,          // checked where the field is read
                         field_aliases: _,         // Kind::Shape
                         reflection_fields: _,     // the nominal table
                         reflection_metadata: _,   // read through the type's own metadata table
                         comparison_equality: _,   // the callee that the checked comparison selects
                         public: _,
                         has_field_defaults: _,        // Kind::FieldSupplier
                         field_default_body: _,        // Kind::Default and Kind::FieldSupplier
                         validated_constructor: _,     // Kind::Nominal and Kind::ValidatedConstructor
                         method_partial_defaults: _,   // Kind::Default
                         display_method: _,            // the callee that the checked rendering selects
                         newtype_deserialize: _,       // named by the input of the generated ingress root
                         newtype_predicates: _,        // Kind::Nominal
                         newtype_string_conversion: _, // named by the input of the generated conversion root
                         derives: _,                   // the native type
                         named_type_identities: _,
                         type_parameters: _,      // the native type
                         type_parameter_count: _, // the native type
                     }| ();
}

/// A two-child thirty-level graph retains declarations once even though its public text has a billion paths.
fn compact_shape_graphs_keep_repeated_edges_and_recursive_ancestors() -> Result<(), String> {
    use crate::stored_shapes::stored_shape;
    use incan_mir_plan_native::ShapeText;

    let mut module = BodyIrModule::declarations_only("app".into());
    for level in 0..=30 {
        let name = format!("Level{level}");
        let mut declaration = nominal(identity(&name, SemanticSourceTargetKind::Model, level), &name, &[]);
        let mut metadata = Vec::new();
        if level < 30 {
            for (position, name) in ["left", "right"].iter().enumerate() {
                declaration.fields.push((*name).into());
                declaration
                    .field_types
                    .push(IncanType::Named(format!("Level{}", level + 1)));
                declaration
                    .field_identities
                    .push(identity(name, SemanticSourceTargetKind::Field, position));
                metadata.push(FieldMetadata {
                    name: (*name).into(),
                    record_identity: vec![
                        0,
                        0,
                        0,
                        0,
                        0,
                        u8::try_from(position + 1).map_err(|error| error.to_string())?,
                    ],
                    record_canonical: true,
                    renamed_from: Vec::new(),
                    renamed_from_lifecycle: None,
                    position,
                    default_is_empty: false,
                    alias: None,
                    description: None,
                    type_name: format!("Level{}", level + 1),
                    has_default: false,
                });
            }
        }
        declaration.reflection_metadata = Some(metadata);
        module.nominal_declarations.push(declaration);
    }
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let shape = stored_shape(&module, &constructors, &IncanType::Named("Level0".into()))?;
    shape.validate_spelling_graph()?;
    // Thirty-one nominal/body pairs and sixty field fragments; no field expands its child into stored text.
    assert_eq!(shape.spelling_graph.len(), 122);
    let text_bytes = shape
        .spelling_graph
        .iter()
        .map(|node| match &node.value {
            ShapeText::Text(text) => text.len(),
            ShapeText::Sequence(prefix, separator, suffix, _) => prefix.len() + separator.len() + suffix.len(),
            _ => 0,
        })
        .sum::<usize>();
    assert!(text_bytes < 4_000, "expanded text entered the graph: {text_bytes}");
    assert!(postcard::to_stdvec(&shape).map_err(|error| error.to_string())?.len() < 32_000);

    // Recursive nominal edges are finite and target-width absence propagates through a cycle in linear work.
    module.nominal_declarations[30].fields = vec!["next".into()];
    module.nominal_declarations[30].field_types = vec![IncanType::Named("Level0".into())];
    let mut recursive_field = module.nominal_declarations[0]
        .reflection_metadata
        .as_ref()
        .ok_or("missing fields")?[0]
        .clone();
    recursive_field.position = 0;
    module.nominal_declarations[30].reflection_metadata = Some(vec![recursive_field]);
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let recursive = stored_shape(&module, &constructors, &IncanType::Named("Level0".into()))?;
    recursive.validate_spelling_graph()?;
    assert!(recursive.root.spelling.is_some());
    assert_eq!(recursive.spelling_graph.len(), 123);
    mixed_generic_carriers_use_one_spelling_anchor(&module)?;
    module.nominal_declarations[30].field_types[0] = IncanType::Primitive(IncanPrimitiveType::Numeric(
        incan_lang::lang::types::numerics::NumericTypeId::ISize,
    ));
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let target_width = stored_shape(&module, &constructors, &IncanType::Named("Level0".into()))?;
    assert!(target_width.root.spelling.is_none());
    Ok(())
}

/// Closed carrier names and equivalent template applications must close the same recursive ancestor.
fn mixed_generic_carriers_use_one_spelling_anchor(module: &BodyIrModule) -> Result<(), String> {
    use incan_mir_plan_native::ShapeText;
    use incan_semantics_core::body_ir::nominal_carrier_key;

    let mut module = module.clone();
    let argument = IncanType::Primitive(IncanPrimitiveType::Int);
    let declaration = &mut module.nominal_declarations[0];
    declaration.type_parameters = vec!["T".into()];
    declaration.type_parameter_count = 1;
    declaration.native_type_arguments = vec![argument.clone()];
    let base = nominal_carrier_key(&declaration.canonical).ok_or("missing generic carrier identity")?;
    let carrier = crate::nominal_instances::nominal_symbol(&base, &declaration.native_type_arguments);
    // A closed layout is named by its specialization and keeps the checker's binding of its template's carrier.
    let owner = declaration.canonical.clone();
    declaration.name = carrier.clone();
    declaration.named_type_identities = nominal(owner.clone(), &carrier, &[(&base, &owner)]).named_type_identities;
    let generic = IncanType::Generic {
        base,
        args: vec![argument],
    };
    module.nominal_declarations[30].field_types[0] = generic.clone();
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let named = crate::stored_shapes::stored_shape(&module, &constructors, &IncanType::Named(carrier))?;
    let template = crate::stored_shapes::stored_shape(&module, &constructors, &generic)?;
    assert_eq!(named.spelling_graph, template.spelling_graph);
    assert_eq!(named.root.spelling, template.root.spelling);
    assert_eq!(
        named
            .spelling_graph
            .iter()
            .filter(|node| matches!(node.value, ShapeText::Nominal(_)))
            .count(),
        31
    );
    Ok(())
}
