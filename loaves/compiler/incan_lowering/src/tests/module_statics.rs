//! A module's static initializer is named by its module's stable identity: a static added to another module never
//! renames it, so a saved product whose frame enters it still links against the current plan.

use std::sync::Arc;

use incan_mir_plan_native::{CalleeKind, Function, Local, PlanType, SourceSpan, TerminatorKind, source_span};
use incan_semantics_core::body_ir::{
    BodyIrModule, Constant, Operand, Statement, StatementKind, StaticDeclaration, StaticInitializer,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolNamespace,
    SymbolOrigin,
};

use super::bodies::empty_body;
use crate::computed_statics::{ModuleInitializer, initialize_module_statics, static_owner};
use crate::module_initializers::ModuleInitializers;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_records::unit_product_nominals;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// A computed static `name` of module `module`, declared at byte `start`.
fn computed(module: &str, name: &str, start: usize) -> StaticDeclaration {
    StaticDeclaration {
        canonical: CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Module(vec![module.into()]),
            declaration_name: name.into(),
            kind: SemanticSourceTargetKind::Static,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(start, start + 10),
        },
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        initial: StaticInitializer::Computed(Box::new(empty_body(name))),
    }
}

fn span() -> SourceSpan {
    source_span("beta.incn", 1, 1)
}

/// The frame of a function of module `owner` that only initializes its module on entry, lowered over `statics`.
fn entering_frame(statics: &[StaticDeclaration], owner: &str) -> Result<Function, String> {
    let mut module = BodyIrModule::declarations_only("main".into());
    module.static_declarations = statics.to_vec();
    let program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    let frame = SyntheticFrame {
        locals: vec![Local {
            ty: PlanType::Unit,
            span: span(),
        }],
        parameter_count: 0,
        file: "beta.incn".into(),
        module_identity: owner.into(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: "read_beta".into(),
        owned: Vec::new(),
    };
    let mut builder = synthetic_builder(program, frame);
    builder.new_block(&span());
    initialize_module_statics(&mut builder, owner, &span())?;
    builder.finish(TerminatorKind::Return, &span());
    Ok(Function::new(
        builder.name,
        Vec::new(),
        PlanType::Unit,
        builder.locals,
        builder.blocks,
        span(),
    ))
}

/// The planned functions a frame calls.
fn planned_calls(function: &Function) -> Vec<String> {
    function
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::Planned(name) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn a_static_added_to_another_module_keeps_a_module_s_initializer_and_its_saved_frames() -> Result<(), String> {
    let before = vec![computed("alpha", "first", 0), computed("beta", "only", 100)];
    let after = vec![
        computed("alpha", "first", 0),
        computed("alpha", "second", 20),
        computed("beta", "only", 100),
    ];
    let alpha = static_owner(&after[0]);
    let beta = static_owner(&after[2]);
    // The frame a saved product holds was lowered before the static was added; it is the frame lowered now.
    let saved = entering_frame(&before, &beta)?;
    assert_eq!(
        saved,
        entering_frame(&after, &beta)?,
        "a static added to another module changed this frame"
    );
    // Its entry call names the initializer the current plan defines for its module.
    let before_index = ModuleInitializers::checked(&before);
    let after_index = ModuleInitializers::checked(&after);
    let initializer = |index: &ModuleInitializers, owner: &str| {
        let cells = index.computed_cells(owner);
        let key = *cells.first().ok_or("missing checked fixture module storage")?;
        Ok::<_, String>(ModuleInitializer::checked(owner, key, cells, &span()))
    };
    let second = initializer(&after_index, &beta)?.lower()?;
    assert_eq!(planned_calls(&saved), [second.name.clone()]);
    assert_eq!(second.name, initializer(&before_index, &beta)?.signature().name);
    // Each module keeps its own initializer.
    let first = initializer(&after_index, &alpha)?.lower()?;
    assert_ne!(first.name, second.name);
    Ok(())
}

/// A storage consumer sees the same checked cell from a live module and from its declaration projection.
#[test]
fn computed_static_storage_omits_initializer_execution() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("main".into());
    module.static_declarations.push(computed("main", "readings", 4));
    let StaticInitializer::Computed(initializer) = &mut module.static_declarations[0].initial else {
        return Err("missing computed fixture initializer".into());
    };
    std::sync::Arc::make_mut(&mut initializer.block).stmts.push(Statement {
        span: initializer.span,
        kind: StatementKind::Return {
            value: Some(Operand::Constant(Constant::Int(17))),
        },
    });
    let mut projected = synthetic_program_context(&module, Arc::default());
    let StaticInitializer::Computed(initializer) = &projected.statics[0].initial else {
        return Err("checked storage lost its initializer role".into());
    };
    assert!(initializer.block.stmts.is_empty());
    let storage = unit_product_nominals(&mut projected, &[]).statics;
    assert_eq!(storage.len(), 1);
    assert!(!storage[0].digest.is_empty());

    let mut live = synthetic_program_context(&module, Arc::default());
    live.statics = Arc::new(module.static_declarations.clone());
    assert_eq!(unit_product_nominals(&mut live, &[]).statics, storage);

    module.static_declarations[0].ty = IncanType::Primitive(IncanPrimitiveType::Float);
    let mut changed = synthetic_program_context(&module, Arc::default());
    assert_ne!(unit_product_nominals(&mut changed, &[]).statics, storage);
    let mut literal = |value| {
        module.static_declarations[0].initial = StaticInitializer::Literal(Constant::Int(value));
        unit_product_nominals(&mut synthetic_program_context(&module, Arc::default()), &[]).statics
    };
    assert_ne!(literal(17), literal(23));
    checked_binary_storage_operands()?;
    Ok(())
}

/// Exercise both copied scalar loads from the joined declarations before executing their binary instruction.
fn checked_binary_storage_operands() -> Result<(), String> {
    use incan_mir_plan_native::operation_recipe::{CallOperation, OperationEffect, OperationRoute};
    use incan_semantics_core::body_ir::{
        BinOp, GlobalPlace, GlobalWritePolicy, LocalDecl, LocalId, LocalOrigin, OwnershipFact, Place, Rvalue, ScopeId,
    };
    use internal_models_native::namespace_operation_sites::{LexicalComponent, LexicalSite, OperationInput};

    use crate::decorator_caches::DecoratorFrame;
    use crate::function_frames::FrameSelection;
    use crate::namespace_executable::NamespaceBodyDemand;

    let mut producer = BodyIrModule::declarations_only("provider".into());
    producer.static_declarations = [("LEFT", 17), ("RIGHT", 3)]
        .into_iter()
        .enumerate()
        .map(|(index, (name, value))| {
            let mut cell = computed("provider", name, index * 10);
            cell.initial = StaticInitializer::Literal(Constant::Int(value));
            cell
        })
        .collect();
    let source = |cell: &StaticDeclaration| {
        Operand::place(
            Place::from_global(GlobalPlace {
                identity: cell.canonical.clone(),
                ty: cell.ty.clone(),
                write_policy: GlobalWritePolicy::ProjectionOnly,
            }),
            OwnershipFact::Copy,
            false,
        )
    };
    let mut body = empty_body("read_binary_cells");
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        body.name.clone(),
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    let place = Place::from_local(LocalId(0));
    body.locals.push(LocalDecl {
        id: LocalId(0),
        name: None,
        identity: None,
        ty: body.return_type.clone(),
        origin: LocalOrigin::Temporary,
        scope: ScopeId(0),
        span: body.span,
    });
    Arc::make_mut(&mut body.block).stmts = vec![
        Statement {
            span: body.span,
            kind: StatementKind::Assign {
                place: place.clone(),
                rvalue: Rvalue::BinaryOp(
                    BinOp::Sub,
                    source(&producer.static_declarations[0]),
                    source(&producer.static_declarations[1]),
                ),
            },
        },
        Statement {
            span: body.span,
            kind: StatementKind::Return {
                value: Some(Operand::place(place, OwnershipFact::Copy, true)),
            },
        },
    ];
    let reader = BodyIrModule::declarations_only("app".into());
    let environment = synthetic_program_context(&producer, Arc::default());
    let selection = || FrameSelection {
        module: &reader,
        program: &environment,
        body: &body,
        unions: &[],
        file: "reader.incn",
        type_arguments: &[],
        role: DecoratorFrame::Normal,
    };
    let demand = NamespaceBodyDemand::OrdinaryFrame {
        page_miss: "binary scalar fixture",
    };
    let frame = selection();
    let mut declared = frame.declare(vec![0].into(), &[]).map_err(|why| why.to_string())?;
    let _ = frame.declare_selected_inputs(&[], frame.role.checked_role(), &mut declared)?;
    let table = declared
        .operation_table
        .as_mut()
        .ok_or("binary fixture has no operation table")?;
    assert_eq!(table.operations.len(), 3);
    assert_eq!(table.operations[0].address.input, OperationInput::WrittenArgument(0));
    assert_eq!(table.operations[1].address.input, OperationInput::WrittenArgument(1));
    // The frame's declaration issues its runtime call once at the frame entry site, where lowering claims it.
    let issued = &table.operations[2];
    assert_eq!(issued.address.input, OperationInput::Element(0));
    assert_eq!(
        table.sites.get(issued.address.site.0),
        Some(&LexicalSite {
            parent: None,
            component: LexicalComponent::Entry,
        })
    );
    let OperationRoute::Call(CallOperation::Declared(effect)) = issued.route else {
        return Err("the frame's runtime call is not a declared call".into());
    };
    assert!(matches!(
        table.effects.get(effect),
        Some(OperationEffect::Target { callee, .. })
            if callee.kind == CalleeKind::External("incan_native_runtime::read_static_int_in_unit".into())
    ));
    table.operations.remove(1);
    let refusal = frame.with_declaration(&[], Ok(declared)).open(demand)?.lower();
    let reason = refusal
        .err()
        .ok_or("checked binary executed without its second scalar recipe")?;
    assert!(
        reason.to_string().contains("[Statement(0)] input WrittenArgument(1)"),
        "{reason}"
    );
    let (function, ..) = selection()
        .prepare(" ", &[])
        .open(demand)?
        .lower()
        .map_err(|why| why.to_string())?;
    let observed = function.blocks.iter().filter(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::External(path) if path == "incan_native_runtime::read_static_int_in_unit"))
    }).count();
    assert_eq!(observed, 2);
    checked_call_storage_operands(&producer, body, source)
}

/// Keep scalar argument selection tied to its bound slot while a permuted call evaluates in written order.
fn checked_call_storage_operands(
    producer: &BodyIrModule,
    mut caller: incan_semantics_core::body_ir::Body,
    source: impl Fn(&StaticDeclaration) -> Operand,
) -> Result<(), String> {
    use incan_semantics_core::body_ir::{
        ArgumentBinding, ArgumentElement, BoundArgument, CallableParam, CallableParamDefault, CallableTarget, Callee,
        LocalId, NamedCallableTarget, Place,
    };
    use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess};
    use internal_models_native::namespace_operation_sites::OperationInput;

    use crate::decorator_caches::DecoratorFrame;
    use crate::function_frames::FrameSelection;
    use crate::namespace_executable::NamespaceBodyDemand;

    let mut callee = empty_body("take_static_inputs");
    let canonical = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        callee.name.clone(),
        SemanticSourceTargetKind::Function,
        callee.span,
    );
    callee.canonical = Some(canonical.clone());
    callee.return_type = caller.return_type.clone();
    for (slot, name) in [(LocalId(0), "left"), (LocalId(1), "right")] {
        callee.params.push(CallableParam {
            local: slot,
            name: name.into(),
            ty: callee.return_type.clone(),
            kind: IncanCallableParamKind::Normal,
            span: callee.span,
            default: CallableParamDefault::Required,
            mutable: false,
            native_owned: false,
            native_vector: false,
            input_access: IncanInputAccess::Inferred,
        });
    }
    let call = NamedCallableTarget {
        name: callee.name.clone(),
        direct_call_id: Some(callee.direct_call_id.clone()),
        builtin: None,
        type_args: Vec::new(),
        binding: ArgumentBinding::Resolved {
            arguments: vec![
                BoundArgument {
                    slot: 1,
                    written_position: 0,
                },
                BoundArgument {
                    slot: 0,
                    written_position: 1,
                },
            ],
            defaulted_slots: Vec::new(),
        },
        canonical: Some(canonical),
        receiver_type: None,
        trait_arguments: None,
    };
    Arc::make_mut(&mut caller.block).stmts[0].kind = StatementKind::Call {
        callee: Callee::Function(CallableTarget::Named(call)),
        args: producer
            .static_declarations
            .iter()
            .map(|cell| ArgumentElement::One(source(cell)))
            .collect(),
        destination: Some(Place::from_local(LocalId(0))),
        may_panic: false,
    };
    let mut reader = BodyIrModule::declarations_only("app".into());
    reader.bodies.push(callee);
    let mut environment = synthetic_program_context(producer, Arc::default());
    environment.body_indices = crate::body_index::body_index(&reader);
    let selection = || FrameSelection {
        module: &reader,
        program: &environment,
        body: &caller,
        unions: &[],
        file: "reader.incn",
        type_arguments: &[],
        role: DecoratorFrame::Normal,
    };
    let demand = NamespaceBodyDemand::OrdinaryFrame {
        page_miss: "bound scalar call fixture",
    };
    let frame = selection();
    let mut declared = frame.declare(vec![0].into(), &[]).map_err(|why| why.to_string())?;
    let _ = frame.declare_selected_inputs(&[], frame.role.checked_role(), &mut declared)?;
    let table = declared
        .operation_table
        .as_mut()
        .ok_or("source call has no operation table")?;
    let mut reads = table.operations.iter().filter(|op| {
        matches!(
            op.route,
            incan_mir_plan_native::operation_recipe::OperationRoute::ScalarRead(_)
        )
    });
    assert_eq!(
        reads.next().map(|op| op.address.input),
        Some(OperationInput::BoundParameter(1))
    );
    assert_eq!(
        reads.next().map(|op| op.address.input),
        Some(OperationInput::BoundParameter(0))
    );
    assert!(reads.next().is_none());
    table
        .operations
        .retain(|op| op.address.input != OperationInput::BoundParameter(0));
    let refuse = frame
        .with_declaration(&[], Ok(declared))
        .open(demand)?
        .lower()
        .err()
        .ok_or("checked source call executed without the second scalar argument's recipe")?;
    assert!(
        refuse.to_string().contains("[Statement(0)] input BoundParameter(0)"),
        "{refuse}"
    );
    let (function, ..) = selection()
        .prepare(" ", &[])
        .open(demand)?
        .lower()
        .map_err(|why| why.to_string())?;
    assert_eq!(planned_calls(&function), ["take_static_inputs"]);
    Ok(())
}
