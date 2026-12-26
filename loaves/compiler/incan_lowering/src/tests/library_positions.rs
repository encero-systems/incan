//! A consumer frame that calls a library function and takes its default holds no position of the library: the
//! default's statements report the call, so a library edit that moves the function lowers the same frame.

use std::sync::Arc;

use incan_mir_plan_native::{Local, PlanType, SourceSpan, source_span};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, BoundArgument, CallableParam, CallableParamDefault, Constant,
    DefaultComputation, LoafCallable, LocalDecl, LocalId, LocalOrigin, NamedCallableTarget, Operand, OwnershipFact,
    Place, Rvalue, ScopeId, Statement, StatementKind,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

const CONSUMER: &str = "src/main.incn";

/// The `int` type of the library function's parameters and result.
fn integer() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Int)
}

/// Where the consumer calls the library function: line 4 of its main module.
fn call_site() -> SourceSpan {
    source_span(CONSUMER, 4, 5)
}

/// `pub def scaled(value: int, factor: int = <a default that computes 2>) -> int` in the library, declared `shift`
/// bytes further down its file.
fn library(shift: usize) -> (CanonicalSymbolId, LoafCallable) {
    let at = |start: usize, end: usize| HirSourceSpan::new(start + shift, end + shift);
    let canonical = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "provider".into(),
            module_path: vec!["lib".into()],
        },
        declaration_name: "scaled".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: at(10, 90),
    };
    let mut frame = empty_body("scaled");
    frame.span = at(10, 90);
    frame.canonical = Some(canonical.clone());
    frame.return_type = integer();
    for index in 0..3u32 {
        frame.locals.push(LocalDecl {
            id: LocalId(index),
            name: None,
            identity: None,
            ty: integer(),
            inferred_loan: false,
            origin: LocalOrigin::Temporary,
            scope: ScopeId(0),
            span: at(20, 25),
        });
    }
    let parameter = |local: u32, name: &str, default: CallableParamDefault| CallableParam {
        local: LocalId(local),
        name: name.into(),
        ty: integer(),
        kind: IncanCallableParamKind::Normal,
        span: at(30, 40),
        default,
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    };
    let default = DefaultComputation {
        span: at(50, 60),
        stmts: vec![Statement {
            span: at(52, 58),
            kind: StatementKind::Assign {
                place: Place::from_local(LocalId(2)),
                rvalue: Rvalue::Use(Operand::Constant(Constant::Int(2))),
            },
        }],
        result: Operand::place(Place::from_local(LocalId(2)), OwnershipFact::Move, false),
    };
    frame.params = vec![
        parameter(0, "value", CallableParamDefault::Required),
        parameter(1, "factor", CallableParamDefault::Source(Box::new(default))),
    ];
    frame.param_locals = vec![LocalId(0), LocalId(1)];
    let callable = LoafCallable {
        canonical: canonical.clone(),
        item: "provider::lib::scaled".into(),
        parameters: vec![integer(), integer()],
        return_type: integer(),
        type_parameters: Vec::new(),
        native_type_arguments: Vec::new(),
        native_callable_parameters: Vec::new(),
        parameter_defaults: Vec::new(),
        declaration_frame: Some(Box::new(frame)),
    };
    (canonical, callable)
}

/// Lower `result = scaled(5)` in the consumer's frame against the library declared `shift` bytes down, and render the
/// frame's locals, blocks and native declarations.
fn consumer_frame(shift: usize) -> Result<String, String> {
    let (canonical, callable) = library(shift);
    let mut module = BodyIrModule::declarations_only("main".into());
    module.loaf_callables.push(callable);
    let span = call_site();
    let local = |ty: PlanType| Local { ty, span: span.clone() };
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            locals: vec![local(PlanType::Unit), local(PlanType::Int)],
            parameter_count: 0,
            file: CONSUMER.into(),
            module_identity: "main".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "main".into(),
            owned: Vec::new(),
        },
    );
    // A consumer file of a hundred ten-byte lines: a library offset read against it would land on a line that moves.
    builder.line_starts = Some((0..100).map(|line| line * 10).collect());
    builder.new_block(&span);
    let target = NamedCallableTarget {
        name: "scaled".into(),
        canonical: Some(canonical),
        direct_call_id: None,
        builtin: None,
        type_args: Vec::new(),
        binding: ArgumentBinding::Resolved {
            arguments: vec![BoundArgument {
                slot: 0,
                written_position: 0,
            }],
            defaulted_slots: vec![1],
        },
        receiver_type: None,
        trait_arguments: None,
    };
    crate::calls::lower_loaf_call(
        &module,
        &mut builder,
        &target,
        &[ArgumentElement::One(Operand::Constant(Constant::Int(5)))],
        &Some(Place::from_local(LocalId(1))),
        &span,
    )?;
    Ok(format!(
        "{:?}\n{:?}\n{:?}",
        builder.locals, builder.blocks, builder.externals
    ))
}

/// A line added above the library function moves it and its default: the consumer's frame is the same, and it names
/// no file but its own.
#[test]
fn a_moved_library_default_lowers_the_same_consumer_frame() -> Result<(), String> {
    let before = consumer_frame(0)?;
    let after = consumer_frame(400)?;
    assert_eq!(before, after);
    assert!(!before.contains("lib.incn") && before.contains(CONSUMER), "{before}");
    Ok(())
}
