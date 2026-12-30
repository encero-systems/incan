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
        synthetic_program_context(&module, Arc::default()).lowering_frame(),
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
    verify_published_generic_positions()?;
    verify_published_product_input_key()
}

/// The producer's generic and its nested closure, with offsets minted from the same Unicode source the publication
/// indexes. The closure returns the integer following a non-ASCII string on its line.
fn published_generic(text: &str) -> Result<(BodyIrModule, crate::program_context::ProgramContext), String> {
    use incan_semantics_core::body_ir::{CallableRepresentation, ClosureBody};
    use incan_semantics_core::executable_representation::{
        ExecutableDiagnosticFacts, PublicationSource, PublishedFile, PublishedSource,
    };
    use incan_semantics_core::function_type;
    use std::collections::BTreeMap;

    let offset = |needle: &str| text.find(needle).ok_or_else(|| format!("fixture has no {needle}"));
    let mut body = empty_body("lifted");
    body.span = HirSourceSpan::new(offset("pub def")?, text.len());
    body.canonical = Some(CanonicalSymbolId {
        origin: SymbolOrigin::Package {
            library: "provider".into(),
            module_path: vec!["lib".into()],
        },
        declaration_name: "lifted".into(),
        declaration_span: body.span,
        namespace: SymbolNamespace::OrdinaryLexical,
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
    });
    body.type_parameters.push("T".into());
    body.callable_representation = Some(CallableRepresentation::default());
    let statement = HirSourceSpan::new(offset("step =")?, text.len() - 1);
    let value = HirSourceSpan::new(offset("7)")?, offset("7)")? + 1);
    for (slot, (ty, span)) in [(function_type(Vec::new(), integer()), statement), (integer(), value)]
        .into_iter()
        .enumerate()
    {
        body.locals.push(LocalDecl {
            id: LocalId(u32::try_from(slot).map_err(|error| error.to_string())?),
            name: None,
            identity: None,
            ty,
            inferred_loan: false,
            origin: LocalOrigin::Temporary,
            scope: ScopeId(0),
            span,
        });
    }
    Arc::make_mut(&mut body.block).stmts.push(Statement {
        span: statement,
        kind: StatementKind::Assign {
            place: Place::from_local(LocalId(0)),
            rvalue: Rvalue::Closure {
                params: Vec::new(),
                captured_operands: Vec::new(),
                body: Box::new(ClosureBody {
                    native_storage: None,
                    original_callable: None,
                    function_item: false,
                    consumes_environment: false,
                    capture_locals: Vec::new(),
                    stmts: vec![Statement {
                        span: value,
                        kind: StatementKind::Assign {
                            place: Place::from_local(LocalId(1)),
                            rvalue: Rvalue::Use(Operand::Constant(Constant::Int(7))),
                        },
                    }],
                    result: Operand::place(Place::from_local(LocalId(1)), OwnershipFact::Copy, false),
                }),
            },
        },
    });
    let identity = body.canonical.clone().ok_or("generic has no identity")?;
    let mut module = BodyIrModule::declarations_only("pub::provider::lib".into());
    module.bodies.push(body);
    let mut program = synthetic_program_context(&module, Arc::default());
    let trivia = text
        .find('#')
        .map(|start| start..text.find('\n').map_or(text.len(), |end| end + 1));
    let positions = incan_semantics_core::native_positions::NativePositionMap::from_checked_source(text, [], trivia)?;
    let index = PublishedFile::from_source(&PublicationSource {
        file: "src/lib.incn",
        text,
        positions: &positions,
    })
    .map_err(|error| error.to_string())?;
    program.dependency_diagnostics = Arc::new(ExecutableDiagnosticFacts {
        sources: BTreeMap::from([(
            identity,
            PublishedSource {
                file: "src/lib.incn".into(),
                index: Arc::new(index),
            },
        )]),
        ..Default::default()
    });
    Ok((module, program))
}

/// A frozen provider's checked generation remains the same across a position-only edit.
#[derive(Debug)]
struct PositionedProvider;

impl crate::PlanDependencySource for PositionedProvider {
    /// The fixture imports no Rust declarations.
    fn definition(
        &self,
        _path: &str,
    ) -> Option<(
        String,
        internal_models_native::library_declaration_rows::LibraryDeclarationKey,
    )> {
        None
    }

    /// Only the selected producer supplies the generic witness.
    fn package_generation(&self, library: &str) -> Option<Arc<str>> {
        (library == "provider").then(|| Arc::from("provider@1#current"))
    }
}

/// Lower a closed published generic through ordinary declaration preparation, with its source text unavailable.
fn lower_published_generic(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
) -> Result<crate::function_frames::LoweredFrame, String> {
    let concrete = crate::type_parameters::instantiate(&module.bodies[0], &[integer()], &[])?;
    crate::function_frames::lower_function(
        module,
        program,
        &concrete,
        &[],
        "",
        "pub::provider::lib",
        &mut Vec::new(),
        &[integer()],
        crate::decorator_caches::DecoratorFrame::Normal,
        &[],
    )
    .map_err(String::from)
}

/// Producer positions place both the generic and its lifted frames. A position-only edit preserves the exact product
/// key and restores both frames from the existing record; the native projection keeps the consumer's native input.
fn verify_published_generic_positions() -> Result<(), String> {
    use crate::instance_products::{InstanceProducts, InstanceSource, instance_key};
    use crate::scalar_store::{retain_scalar, retained_scalar};
    use incan_mir_plan_native::{source_span, unit_nominals};
    use std::collections::BTreeSet;

    let source = "pub def lifted[T]() -> None:\n    step = () => (\"é\", 7)[1]\n";
    let (before_module, mut before_program) = published_generic(source)?;
    let (after_module, mut after_program) = published_generic(&format!("# moved\n{source}"))?;
    for program in [&mut before_program, &mut after_program] {
        Arc::make_mut(&mut program.recorded).select_dependencies(Arc::new(PositionedProvider));
    }
    let (before, runtime, _, lifted) = lower_published_generic(&before_module, &before_program)?;
    let (after, _, _, after_lifted) = lower_published_generic(&after_module, &after_program)?;
    let file = "source/loaves/provider/src/lib.incn";
    assert_eq!(before.span, source_span(file, 1, 1));
    assert_eq!(after.span, source_span(file, 2, 1));
    assert!(!lifted.is_empty(), "the generic did not lift its closure");
    assert!(
        lifted
            .iter()
            .all(|frame| frame.span.file.as_str() == file && frame.span.line == 2)
    );
    let column = i64::try_from(
        source
            .lines()
            .nth(1)
            .ok_or("missing closure line")?
            .find("7)")
            .ok_or("missing closure value")?,
    )
    .map_err(|error| error.to_string())?
        + 1;
    assert!(
        lifted
            .iter()
            .flat_map(|frame| &frame.blocks)
            .flat_map(|block| &block.statements)
            .any(|statement| statement.span == source_span(file, 2, column)),
        "lifted statements lost producer offsets"
    );
    let temporary = std::env::temp_dir().join(format!("incan-published-generic-{}", std::process::id()));
    std::fs::create_dir_all(&temporary).map_err(|error| error.to_string())?;
    let directory = temporary.to_str().ok_or("non-UTF-8 product directory")?;
    let products = InstanceProducts {
        directory: directory.into(),
        generation: Some("compiler".into()),
        admitted: Arc::default(),
        report: Some("report".into()),
        overflow_checks: false,
        linked: Arc::default(),
    };
    let request = |body| crate::type_parameters::Instance {
        body,
        arguments: vec![integer()],
        owned_callable_slots: Vec::new(),
        original_callable: false,
        callable_defaults: Vec::new(),
    };
    let frame = InstanceSource {
        source: "",
        file: "pub::provider::lib",
    };
    let old_request = request(before_module.bodies[0].clone());
    let new_request = request(after_module.bodies[0].clone());
    let old = instance_key(&products, &before_module, &before_program, &old_request, &frame)??;
    let new = instance_key(&products, &after_module, &after_program, &new_request, &frame)??;
    assert_eq!(
        old.inputs().key,
        new.inputs().key,
        "producer positions entered the product key"
    );
    retain_scalar(
        directory,
        &old.inputs().key,
        &before,
        &runtime,
        &[],
        &old.inputs().positions,
        &lifted,
        &[],
    )?;
    let nominals = unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let restored = retained_scalar(
        directory,
        &new.inputs().key,
        &nominals,
        &BTreeSet::new(),
        None,
        Some(&new.inputs().span),
        &new.inputs().positions,
    )
    .ok_or("a position-only edit lost the generic product")?;
    assert_eq!(restored.0, after);
    assert_eq!(restored.3, after_lifted);
    let old_bytes = projected_generic_bytes(&before_program, &before, &lifted)?;
    let new_bytes = projected_generic_bytes(&after_program, &after, &after_lifted)?;
    assert_eq!(
        old_bytes, new_bytes,
        "a producer position edit changed the consumer native input"
    );
    std::fs::remove_dir_all(temporary).map_err(|error| error.to_string())?;
    Ok(())
}

/// Serialize only the generic's native input view, projecting producer positions outside semantic identity.
fn projected_generic_bytes(
    program: &crate::program_context::ProgramContext,
    frame: &incan_mir_plan_native::Function,
    lifted: &[incan_mir_plan_native::Function],
) -> Result<Vec<u8>, String> {
    let projections = Arc::new(
        program
            .dependency_diagnostics
            .native_sources()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(file, index)| (file, index.positions.clone()))
            .collect(),
    );
    incan_mir_plan_native::with_native_positions(&projections, || postcard::to_allocvec(&(frame, lifted)))
        .map_err(|error| error.to_string())
}

/// Published geometry replaces the cold position map without changing any input of the existing records key.
fn verify_published_product_input_key() -> Result<(), String> {
    use crate::plan_product_inputs::{
        PublishedProductSource, ordinary_product_inputs, ordinary_product_inputs_with_published_source,
    };
    let text = "pub def lifted[T]() -> None:\n    step = () => (\"é\", 7)[1]\n";
    let (module, program) = published_generic(text)?;
    let body = &module.bodies[0];
    let canonical = body.canonical.as_ref().ok_or("generic has no identity")?;
    let source = program
        .dependency_diagnostics
        .sources
        .get(canonical)
        .ok_or("generic has no producer source")?;
    let file = source.native_file("provider");
    let witnesses = Default::default();
    let legacy = ordinary_product_inputs(
        &module,
        body,
        "",
        "pub::provider::lib",
        false,
        Some("products"),
        &witnesses,
        true,
        Some("compiler"),
        Some("same-witness"),
        &program.recorded,
    )?
    .ok_or("generic has no original key")?;
    let bound = ordinary_product_inputs_with_published_source(
        &module,
        body,
        "",
        "pub::provider::lib",
        false,
        Some("products"),
        &witnesses,
        true,
        Some("compiler"),
        Some("same-witness"),
        &program.recorded,
        Some(PublishedProductSource {
            source,
            library: "provider",
        }),
    )?
    .ok_or("generic has no bound key")?;
    assert_eq!(
        bound.key, legacy.key,
        "published geometry changed an existing key input"
    );
    assert_eq!(bound.span, source_span(&file, 1, 1));
    assert_eq!(bound.positions.len(), legacy.positions.len());
    Ok(())
}
