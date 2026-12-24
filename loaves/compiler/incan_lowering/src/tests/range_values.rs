//! A builtin range bound to a local is a value: each loop and generator expression over it starts its own cursor
//! from its bounds, and a list is built only for a reader that observes one.

use std::collections::BTreeSet;
use std::sync::Arc;

use incan_lang::lang::builtins::BuiltinFnId;
use incan_mir_plan_native::{CalleeKind, Function, TerminatorKind};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Block, Body, BodyIrModule, CallableTarget, Callee, Constant, GeneratorBody,
    IterProtocol, LocalDecl, LocalId, LocalOrigin, NamedCallableTarget, Operand, OwnershipFact, Place, PlaceElem,
    Rvalue, ScopeId, Statement, StatementKind,
};
use incan_semantics_core::{CanonicalSymbolId, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, generic};

use super::bodies::empty_body;
use crate::decorator_caches::DecoratorFrame;
use crate::frame_storage_inputs::FrameStorage;
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::constructor_index;
use crate::program_context::synthetic_program_context;

const START_CURSOR: &str = "incan_native_runtime::range_generator";
const VALIDATE: &str = "incan_native_runtime::validate_range";

fn integer() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Int)
}

fn integers() -> IncanType {
    generic("List".to_owned(), vec![integer()])
}

/// The body of `def observe() -> None` in module `app`, with no statements yet.
fn function() -> Body {
    let mut body = empty_body("observe");
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "observe",
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body
}

/// Add a local of type `ty` with the given origin.
fn local(body: &mut Body, ty: IncanType, origin: LocalOrigin) -> LocalId {
    let id = LocalId(u32::try_from(body.locals.len()).unwrap_or(u32::MAX));
    body.locals.push(LocalDecl {
        id,
        name: None,
        identity: None,
        ty,
        inferred_loan: false,
        origin,
        scope: ScopeId(0),
        span: body.span,
    });
    id
}

fn statement(body: &Body, kind: StatementKind) -> Statement {
    Statement { span: body.span, kind }
}

/// `destination = range(end)`, as the checker records the builtin call.
fn range_call(body: &Body, destination: LocalId, end: i64) -> Statement {
    let target = NamedCallableTarget {
        name: "range".into(),
        direct_call_id: None,
        builtin: Some(BuiltinFnId::Range),
        type_args: Vec::new(),
        binding: ArgumentBinding::UnresolvedPositional,
        canonical: None,
        receiver_type: None,
        trait_arguments: None,
    };
    statement(
        body,
        StatementKind::Call {
            destination: Some(Place::from_local(destination)),
            callee: Callee::Function(CallableTarget::Named(target)),
            args: vec![ArgumentElement::One(Operand::Constant(Constant::Int(end)))],
            may_panic: false,
        },
    )
}

/// `destination = source`, read with `fact`.
fn copy(body: &Body, destination: LocalId, source: LocalId, fact: OwnershipFact) -> Statement {
    statement(
        body,
        StatementKind::Assign {
            place: Place::from_local(destination),
            rvalue: Rvalue::Use(Operand::place(
                Place::from_local(source),
                fact,
                fact == OwnershipFact::Move,
            )),
        },
    )
}

/// `for item in values: ...`, as Body IR lowers it: a cursor initialized from a borrow, polled in a loop.
fn walk(body: &mut Body, values: LocalId) -> Vec<Statement> {
    let cursor = local(body, integers(), LocalOrigin::Temporary);
    let item = local(body, integer(), LocalOrigin::UserBinding);
    let next = statement(
        body,
        StatementKind::IterNext {
            destination: Place::from_local(item),
            iterator: Operand::place(Place::from_local(cursor), OwnershipFact::Borrow, false),
            protocol: IterProtocol::Builtin,
        },
    );
    vec![
        copy(body, cursor, values, OwnershipFact::Borrow),
        statement(
            body,
            StatementKind::Loop {
                body: Block {
                    scope: ScopeId(2),
                    stmts: vec![next],
                },
            },
        ),
        statement(body, StatementKind::Drop { local: cursor }),
    ]
}

/// `values = range(3)`: the producer temporary and the binding it moves into.
fn bound_range(body: &mut Body) -> (LocalId, Vec<Statement>) {
    let produced = local(body, integers(), LocalOrigin::Temporary);
    let values = local(body, integers(), LocalOrigin::UserBinding);
    let statements = vec![
        range_call(body, produced, 3),
        copy(body, values, produced, OwnershipFact::Move),
    ];
    (values, statements)
}

/// `values = range(3)`, then `for _ in range(2): for v in values: ...`.
fn nested_walk() -> Body {
    let mut body = function();
    let (values, mut statements) = bound_range(&mut body);
    let inner = walk(&mut body, values);
    let outer = local(&mut body, integers(), LocalOrigin::Temporary);
    statements.push(range_call(&body, outer, 2));
    let mut outer_walk = walk(&mut body, outer);
    if let StatementKind::Loop { body: block } = &mut outer_walk[1].kind {
        block.stmts.extend(inner);
    }
    statements.extend(outer_walk);
    Arc::make_mut(&mut body.block).stmts = statements;
    body
}

fn lowered(body: &Body) -> Result<LoweredFrame, String> {
    let module = BodyIrModule::declarations_only("app".into());
    let constructors = Arc::new(constructor_index(&module.nominal_declarations));
    let mut program = synthetic_program_context(&module, constructors);
    program.body_indices = crate::body_index::body_index(&module);
    let selection = FrameSelection {
        module: &module,
        program: &program,
        body,
        unions: &[],
        file: "ranges.incn",
        type_arguments: &[],
        role: DecoratorFrame::Normal,
    };
    selection
        .prepare(" ", &[])
        .open(NamespaceBodyDemand::OrdinaryFrame {
            page_miss: "range value fixture",
        })?
        .lower(&mut Vec::new())
        .map_err(|why| why.to_string())
}

/// Count the call sites of the native function `path`.
fn calls_of(function: &Function, path: &str) -> usize {
    function
        .blocks
        .iter()
        .filter(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                if matches!(&callee.kind, CalleeKind::External(name) | CalleeKind::Instantiated(name, _) if name == path))
        })
        .count()
}

/// Whether any call site collects a cursor into a list.
fn collects(function: &Function) -> bool {
    function.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(callee.kind, CalleeKind::CollectGenerator(..)))
    })
}

fn slot(local: LocalId) -> i64 {
    i64::from(local.0) + 1
}

/// A range bound to a local and walked by an inner loop on every pass of an outer loop is stored as its bounds; the
/// inner loop's cursor starts afresh from them at each pass, so no pass sees a cursor an earlier pass used up.
#[test]
fn a_nested_loop_over_a_bound_range_starts_a_cursor_per_pass() -> Result<(), String> {
    let body = nested_walk();
    let storage = FrameStorage::of(&body);
    // The inner producer and its binding, and the outer producer, keep their bounds; both cursors start from them.
    assert_eq!(storage.ranges.values, BTreeSet::from([1, 2, 5]));
    assert_eq!(storage.ranges.cursors, BTreeSet::from([3, 6]));
    let (function, ..) = lowered(&body)?;
    assert!(!collects(&function), "a walked range builds no list");
    assert_eq!(
        calls_of(&function, VALIDATE),
        2,
        "each range is validated where it is produced"
    );
    // One cursor start per loop: the inner one sits inside the outer loop, so it runs on every pass.
    assert_eq!(calls_of(&function, START_CURSOR), 2);
    Ok(())
}

/// A generator expression over a bound range reads it as its source without observing a list.
#[test]
fn a_generator_expression_over_a_bound_range_keeps_its_bounds() {
    let mut body = function();
    let (values, mut statements) = bound_range(&mut body);
    let generated = local(
        &mut body,
        generic("Generator".to_owned(), vec![integer()]),
        LocalOrigin::UserBinding,
    );
    let source_local = local(&mut body, integers(), LocalOrigin::Temporary);
    statements.push(statement(
        &body,
        StatementKind::Assign {
            place: Place::from_local(generated),
            rvalue: Rvalue::Generator {
                source: Operand::place(Place::from_local(values), OwnershipFact::Borrow, false),
                captured_operands: Vec::new(),
                body: Box::new(GeneratorBody {
                    source_local,
                    capture_locals: Vec::new(),
                    stmts: Vec::new(),
                }),
            },
        },
    ));
    Arc::make_mut(&mut body.block).stmts = statements;
    let storage = FrameStorage::of(&body);
    assert_eq!(storage.ranges.values, BTreeSet::from([slot(values) - 1, slot(values)]));
    assert!(storage.ranges.cursors.is_empty());
}

/// Every producer of a reassigned local counts: an index read of the first range keeps both ranges lists, so the
/// index reads a list wherever the loop over the second range runs.
#[test]
fn an_index_read_before_a_reassignment_keeps_every_producer_a_list() -> Result<(), String> {
    let mut body = function();
    let (values, mut statements) = bound_range(&mut body);
    let first = local(&mut body, integer(), LocalOrigin::Temporary);
    let mut element = Place::from_local(values);
    element
        .projection
        .push(PlaceElem::Index(Box::new(Operand::Constant(Constant::Int(0)))));
    statements.push(statement(
        &body,
        StatementKind::Assign {
            place: Place::from_local(first),
            rvalue: Rvalue::Use(Operand::place(element, OwnershipFact::Copy, false)),
        },
    ));
    let second = local(&mut body, integers(), LocalOrigin::Temporary);
    statements.push(range_call(&body, second, 4));
    statements.push(copy(&body, values, second, OwnershipFact::Move));
    statements.extend(walk(&mut body, values));
    Arc::make_mut(&mut body.block).stmts = statements;
    let storage = FrameStorage::of(&body);
    assert!(storage.ranges.values.is_empty(), "{:?}", storage.ranges.values);
    assert!(storage.ranges.cursors.is_empty());
    let (function, ..) = lowered(&body)?;
    assert_eq!(calls_of(&function, START_CURSOR), 2, "both ranges are built as lists");
    assert!(collects(&function));
    Ok(())
}

/// A range read by anything other than a loop, a copy or a generator source is observed as its list.
#[test]
fn an_observed_range_is_one_list() {
    let mut body = function();
    let (values, mut statements) = bound_range(&mut body);
    let shown = local(&mut body, integers(), LocalOrigin::Temporary);
    statements.push(statement(
        &body,
        StatementKind::Expr {
            value: Operand::place(Place::from_local(values), OwnershipFact::Borrow, false),
        },
    ));
    statements.push(copy(&body, shown, values, OwnershipFact::Borrow));
    Arc::make_mut(&mut body.block).stmts = statements;
    let storage = FrameStorage::of(&body);
    assert!(storage.ranges.values.is_empty(), "{:?}", storage.ranges.values);
}

/// A parameter keeps the storage its signature gives it, even when the body rebinds it to a range.
#[test]
fn a_parameter_rebound_to_a_range_stays_a_list() {
    let mut body = function();
    let parameter = local(&mut body, integers(), LocalOrigin::UserBinding);
    body.params.push(incan_semantics_core::body_ir::CallableParam {
        local: parameter,
        name: "values".into(),
        ty: integers(),
        kind: incan_semantics_core::IncanCallableParamKind::Normal,
        span: body.span,
        default: incan_semantics_core::body_ir::CallableParamDefault::Required,
        mutable: true,
        native_owned: false,
        native_vector: false,
        input_access: incan_semantics_core::IncanInputAccess::Inferred,
    });
    let produced = local(&mut body, integers(), LocalOrigin::Temporary);
    let mut statements = vec![
        range_call(&body, produced, 3),
        copy(&body, parameter, produced, OwnershipFact::Move),
    ];
    statements.extend(walk(&mut body, parameter));
    Arc::make_mut(&mut body.block).stmts = statements;
    let storage = FrameStorage::of(&body);
    assert!(storage.ranges.values.is_empty(), "{:?}", storage.ranges.values);
}
