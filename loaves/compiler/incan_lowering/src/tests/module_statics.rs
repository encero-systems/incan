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
fn entering_frame(statics: &[StaticDeclaration], owner: &str) -> Function {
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
    initialize_module_statics(&mut builder, owner, &span());
    builder.finish(TerminatorKind::Return, &span());
    Function::new(
        builder.name,
        Vec::new(),
        PlanType::Unit,
        builder.locals,
        builder.blocks,
        span(),
    )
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
    let saved = entering_frame(&before, &beta);
    assert_eq!(
        saved,
        entering_frame(&after, &beta),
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
    let second = initializer(&after_index, &beta)?.lower();
    assert_eq!(planned_calls(&saved), [second.name.clone()]);
    assert_eq!(second.name, initializer(&before_index, &beta)?.signature().name);
    // Each module keeps its own initializer.
    let first = initializer(&after_index, &alpha)?.lower();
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
    Ok(())
}
