//! A frame declares each native call that lowering selects for its storage. Every body here is lowered the way an
//! authored frame is.

use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, Function, ListLeaf, PlanType, Projection, RvalueKind, TerminatorKind, TupleElement, source_span,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentBinding, ArgumentElement, Block, Body, BodyIrModule, BoundArgument, CallableParam,
    CallableParamDefault, CallableTarget, Callee, DictEntry, GlobalPlace, GlobalWritePolicy, IterProtocol, LocalDecl,
    LocalId, LocalOrigin, MethodTarget, NamedCallableTarget, Operand, OwnershipFact, Place, PlaceElem, Rvalue, ScopeId,
    Statement, StatementKind, StaticDeclaration, StaticInitializer,
};
use incan_semantics_core::{
    CanonicalSymbolId, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, generic,
};

use super::bodies::empty_body;
use super::enum_layouts::source_enum;
use super::model_types::nominal;
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::list_iteration::is_shared_item;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::constructor_index;
use crate::program_context::synthetic_program_context;
use crate::slice_inputs::slice_element_declaration;

/// The ordinary integer leaf used by the storage fixtures.
fn integer() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Int)
}

/// A checked builtin list containing `element`.
fn list_of(element: IncanType) -> IncanType {
    generic("List".to_owned(), vec![element])
}

/// A module holding the model `Entry` and the enum `Shape`, whose one variant carries a list.
fn declarations() -> BodyIrModule {
    let mut module = BodyIrModule::declarations_only("app".into());
    let owner = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "Entry",
        SemanticSourceTargetKind::Model,
        incan_semantics_core::HirSourceSpan::new(20, 30),
    );
    let mut entry = nominal(owner, "Entry", &[]);
    entry.fields = vec!["rank".into()];
    entry.field_types = vec![integer()];
    entry.field_public = vec![true];
    module.nominal_declarations.push(entry);
    module
        .enum_declarations
        .push(source_enum("Shape", &[], vec![list_of(integer())]));
    module
}

/// A body named `name` that a unit can select, with no statements.
fn function(name: &str) -> Body {
    let mut body = empty_body(name);
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        name,
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body
}

/// Add a slot of type `ty` to `body`.
fn local(body: &mut Body, ty: IncanType) -> LocalId {
    let id = LocalId(u32::try_from(body.locals.len()).unwrap_or(u32::MAX));
    body.locals.push(LocalDecl {
        id,
        name: None,
        identity: None,
        ty,
        inferred_loan: false,
        origin: LocalOrigin::Temporary,
        scope: ScopeId(0),
        span: body.span,
    });
    id
}

/// Add a parameter of type `ty`, which the body may change when it is `mutable`.
fn parameter(body: &mut Body, name: &str, ty: IncanType, mutable: bool) -> LocalId {
    let id = local(body, ty.clone());
    body.params.push(CallableParam {
        local: id,
        name: name.into(),
        ty,
        kind: IncanCallableParamKind::Normal,
        span: body.span,
        default: CallableParamDefault::Required,
        mutable,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    });
    id
}

/// Append one statement of `kind` to `body`.
fn push(body: &mut Body, kind: StatementKind) {
    let span = body.span;
    Arc::make_mut(&mut body.block).stmts.push(Statement { span, kind });
}

/// Lower `body` in `module`.
fn lowered(module: &BodyIrModule, body: &Body) -> Result<LoweredFrame, String> {
    lowered_for(module, body, &[])
}

/// Lower the instance of `body` that `type_arguments` selects.
fn lowered_for(module: &BodyIrModule, body: &Body, type_arguments: &[IncanType]) -> Result<LoweredFrame, String> {
    lowered_in(module, body, type_arguments, &[])
}

/// Lower `body` in a test unit whose session collected `tests` from the fixture's file.
fn lowered_in(
    module: &BodyIrModule,
    body: &Body,
    type_arguments: &[IncanType],
    tests: &[String],
) -> Result<LoweredFrame, String> {
    lowered_as(module, body, type_arguments, tests, DecoratorFrame::Normal)
}

/// Lower `body` in its decorator role, retaining its demanded intrinsic carriers through both declaration and body
/// lowering as the normal entry point does.
fn lowered_as(
    module: &BodyIrModule,
    body: &Body,
    type_arguments: &[IncanType],
    tests: &[String],
    role: DecoratorFrame,
) -> Result<LoweredFrame, String> {
    let constructors = Arc::new(constructor_index(&module.nominal_declarations));
    let mut intrinsics = Vec::new();
    crate::options::retain_body_carriers(
        &constructors,
        module,
        &mut intrinsics,
        body,
        "reads.incn",
        &Default::default(),
    )?;
    let mut program = synthetic_program_context(module, constructors);
    program.body_indices = crate::body_index::body_index(module);
    program.test_unit = true;
    program.collect_tests("reads.incn", tests);
    let selection = FrameSelection {
        module,
        program: &program,
        body,
        unions: &[],
        file: "reads.incn",
        type_arguments,
        role,
    };
    selection
        .prepare(" ", &intrinsics)
        .open(NamespaceBodyDemand::OrdinaryFrame {
            page_miss: "declared read fixture",
        })?
        .lower(&mut intrinsics)
        .map_err(|why| why.to_string())
}

/// Name the native functions that `frame` declares.
fn declared(frame: &LoweredFrame) -> Vec<&str> {
    frame.1.iter().map(|external| external.path.as_str()).collect()
}

/// Count the calls of the native function `path`.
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

/// The body of `def change(mut items: list[Element]) -> None`, which loops over its input and changes each item.
fn changing_loop(element: IncanType) -> Body {
    let mut body = function("change");
    let items = parameter(&mut body, "items", list_of(element.clone()), true);
    let cursor = local(&mut body, list_of(element.clone()));
    let item = local(&mut body, element);
    let span = body.span;
    let next = Statement {
        span,
        kind: StatementKind::IterNext {
            destination: Place::from_local(item),
            iterator: Operand::place(Place::from_local(cursor), OwnershipFact::Borrow, false),
            protocol: IterProtocol::Builtin,
        },
    };
    Arc::make_mut(&mut body.block).stmts = vec![
        Statement {
            span,
            kind: StatementKind::Assign {
                place: Place::from_local(cursor),
                rvalue: Rvalue::Use(Operand::place(
                    Place::from_local(items),
                    OwnershipFact::MutBorrow,
                    false,
                )),
            },
        },
        Statement {
            span,
            kind: StatementKind::Loop {
                body: Block {
                    scope: ScopeId(1),
                    stmts: vec![next],
                },
            },
        },
    ];
    body
}

/// A collected test's entry installs the panic hook that reports through the harness's capture; the same body
/// uncollected installs none, and neither declares a program's direct-writing hook.
#[test]
fn a_collected_test_declares_the_capturing_panic_hook() -> Result<(), String> {
    let module = declarations();
    let body = function("test_lookup");
    let program = "incan_native_runtime::initialize_panic_hook";
    let test = "incan_native_runtime::initialize_test_panic_hook";
    let ordinary = lowered(&module, &body)?;
    assert!(!declared(&ordinary).contains(&test));
    assert_eq!(calls_of(&ordinary.0, test), 0);
    let collected = lowered_in(&module, &body, &[], &["test_lookup".to_owned()])?;
    assert!(declared(&collected).contains(&test));
    assert_eq!(calls_of(&collected.0, test), 1);
    assert_eq!(calls_of(&collected.0, program), 0);

    // Calling main from a test leaves process setup to the harness, including retained import output.
    let mut entry_module = declarations();
    let main = function("main");
    entry_module
        .entrypoint_effects
        .push(incan_semantics_core::body_ir::EntrypointEffect::PrintText {
            text: "startup only".into(),
            span: main.span,
        });
    for tests in [Vec::new(), vec!["test_lookup".to_owned()]] {
        let ordinary_main = lowered_in(&entry_module, &main, &[], &tests)?;
        assert!(!declared(&ordinary_main).contains(&program));
        assert_eq!(calls_of(&ordinary_main.0, program), 0);
        assert!(!declared(&ordinary_main).contains(&test));
        assert!(!declared(&ordinary_main).contains(&crate::frame_runtime::PRINTLN_TEXT));
    }
    Ok(())
}

/// A collected test's entry binds its launcher's policy before its body, as a program entry does, so a value the test
/// writes into its environment is never read as its policy; the same body uncollected binds nothing.
#[test]
fn a_collected_test_binds_its_launch_policy_on_entry() -> Result<(), String> {
    let module = declarations();
    let body = function("test_lookup");
    let invocation = "incan_native_runtime::initialize_invocation";
    let ordinary = lowered(&module, &body)?;
    assert_eq!(calls_of(&ordinary.0, invocation), 0);
    let collected = lowered_in(&module, &body, &[], &["test_lookup".to_owned()])?;
    assert!(declared(&collected).contains(&invocation));
    assert_eq!(calls_of(&collected.0, invocation), 1);
    Ok(())
}

/// The entries a test runner registers besides a plain function bind the policy too: a file group's and a batch's
/// entry function, and an async test, whose entry binds before its first poll runs the body.
#[test]
fn a_group_a_batch_and_an_async_test_bind_their_launch_policy_on_entry() -> Result<(), String> {
    let module = declarations();
    let invocation = "incan_native_runtime::initialize_invocation";
    for name in ["incan_case_group", "incan_case_batch"] {
        let collected = lowered_in(&module, &function(name), &[], &[name.to_owned()])?;
        assert_eq!(calls_of(&collected.0, invocation), 1, "{name}");
    }
    let mut asynchronous = function("test_waits");
    asynchronous.is_async = true;
    let collected = lowered_in(&module, &asynchronous, &[], &["test_waits".to_owned()])?;
    assert!(declared(&collected).contains(&invocation));
    assert_eq!(calls_of(&collected.0, invocation), 1);
    Ok(())
}

/// A decorated test binds the policy in the wrapper the runner registers, its ordinary frame, and not again in the
/// decorated original the wrapper calls.
#[test]
fn a_decorated_test_binds_its_launch_policy_in_its_registered_wrapper() -> Result<(), String> {
    let module = declarations();
    let body = function("test_decorated");
    let invocation = "incan_native_runtime::initialize_invocation";
    let tests = ["test_decorated".to_owned()];
    let wrapper = lowered_as(&module, &body, &[], &tests, DecoratorFrame::Normal)?;
    assert_eq!(calls_of(&wrapper.0, invocation), 1);
    let original = lowered_as(&module, &body, &[], &tests, DecoratorFrame::Original)?;
    assert_eq!(calls_of(&original.0, invocation), 0);
    Ok(())
}

/// A loop's whole initialization determines its cursor ownership: item borrows and projected replacements preserve the
/// borrowed cursor, while a dictionary transfer owns its native key iterator and its exit cleanup.
#[test]
fn a_changing_loop_declares_the_borrow_of_each_item() -> Result<(), String> {
    let module = declarations();
    let elements = [
        ("model", IncanType::Named("Entry".into())),
        ("list", list_of(integer())),
        ("tuple", IncanType::Tuple(vec![list_of(integer()), integer()])),
        ("enum", IncanType::Named(module.enum_declarations[0].carrier_name())),
        ("dict", generic("Dict".to_owned(), vec![integer(), integer()])),
        ("set", generic("Set".to_owned(), vec![integer()])),
    ];
    for (kind, element) in elements {
        let (function, ..) = lowered(&module, &changing_loop(element)).map_err(|why| format!("{kind}: {why}"))?;
        assert_eq!(
            calls_of(&function, "incan_native_runtime::borrow_list_mut"),
            1,
            "{kind}"
        );
        assert_eq!(calls_of(&function, "incan_native_runtime::get_list"), 0, "{kind}");
    }
    // One cursor can be polled at several control-flow sites; its storage still settles exactly once.
    let mut body = changing_loop(integer());
    let StatementKind::Loop { body: nested } = &mut Arc::make_mut(&mut body.block).stmts[1].kind else {
        return Err("fixture has no loop".into());
    };
    nested.stmts.push(nested.stmts[0].clone());
    let storage = crate::frame_storage_inputs::FrameStorage::of(&body);
    assert_eq!(storage.polls.len(), 1, "one classification per cursor slot");

    // Replacing an entry through the polled cursor does not move the cursor itself.
    let mut body = changing_loop(list_of(integer()));
    let moved = Place::from_local(body.locals[2].id);
    let StatementKind::Assign { place, .. } = &Arc::make_mut(&mut body.block).stmts[0].kind else {
        return Err("fixture has no cursor initializer".into());
    };
    let cursor = place.clone();
    let mut entry = cursor.clone();
    entry.projection.push(PlaceElem::Index(Box::new(Operand::Constant(
        incan_semantics_core::body_ir::Constant::Int(0),
    ))));
    push(
        &mut body,
        StatementKind::Assign {
            place: entry,
            rvalue: Rvalue::Use(Operand::place(moved, OwnershipFact::Move, true)),
        },
    );
    assert!(crate::frame_storage_inputs::FrameStorage::of(&body).taking.is_empty());

    // A whole dictionary initializer really does transfer ownership, and its poll yields an owned key.
    let mut body = changing_loop(integer());
    let dictionary = generic("Dict".into(), vec![integer(), list_of(integer())]);
    body.locals[0].ty = dictionary.clone();
    body.locals[1].ty = dictionary.clone();
    body.params[0].ty = dictionary;
    body.params[0].native_owned = true;
    body.params[0].mutable = false;
    let StatementKind::Assign {
        rvalue: Rvalue::Use(Operand::Place(read)),
        ..
    } = &mut Arc::make_mut(&mut body.block).stmts[0].kind
    else {
        return Err("fixture has no dictionary initializer".into());
    };
    read.fact = OwnershipFact::Move;
    read.last_use = true;
    let StatementKind::Loop { body: nested } = &mut Arc::make_mut(&mut body.block).stmts[1].kind else {
        return Err("fixture has no dictionary loop".into());
    };
    let StatementKind::IterNext {
        iterator: Operand::Place(read),
        ..
    } = &mut nested.stmts[0].kind
    else {
        return Err("fixture has no dictionary poll".into());
    };
    read.fact = OwnershipFact::MutBorrow;
    let (function, ..) = lowered(&module, &body)?;
    assert_eq!(calls_of(&function, "std::collections::HashMap::into_keys"), 1);
    assert_eq!(calls_of(&function, "core::iter::Iterator::next"), 1);
    assert_eq!(calls_of(&function, "core::clone::Clone::clone"), 0);
    assert_eq!(calls_of(&function, "incan_native_runtime::clone_dict"), 0);
    assert!(function.locals.iter().any(|local| matches!(&local.ty,
        PlanType::Applied(path, _) if path == "std::collections::hash_map::IntoKeys")));
    let cursor_drops = function
        .blocks
        .iter()
        .filter(|block| {
            !block.cleanup
                && matches!(&block.terminator.kind, TerminatorKind::Drop(place, ..)
            if usize::try_from(place.local).ok().and_then(|slot| function.locals.get(slot))
                .is_some_and(|local| matches!(&local.ty,
                    PlanType::Applied(path, _) if path == "std::collections::hash_map::IntoKeys")))
        })
        .count();
    assert_eq!(cursor_drops, 1, "the common loop exit drops all unvisited entries once");
    Ok(())
}

/// The body of `def read(table: Borrowed[Dict[str, str]]) -> None`, which binds a shared alias of its table.
fn aliasing_a_table() -> Body {
    let text = || IncanType::Primitive(IncanPrimitiveType::Str);
    let shared = IncanType::Ref(Box::new(generic("Dict".to_owned(), vec![text(), text()])));
    let mut body = function("read");
    let table = parameter(&mut body, "table", shared.clone(), false);
    let alias = local(&mut body, shared);
    push(
        &mut body,
        StatementKind::Assign {
            place: Place::from_local(alias),
            rvalue: Rvalue::Use(Operand::place(Place::from_local(table), OwnershipFact::Borrow, false)),
        },
    );
    body
}

/// A shared alias of a dictionary is no loop's iterator, so binding it starts no native walk.
#[test]
fn an_alias_of_a_dictionary_starts_no_walk() -> Result<(), String> {
    let frame = lowered(&declarations(), &aliasing_a_table())?;
    assert_eq!(declared(&frame), Vec::<&str>::new());
    Ok(())
}

/// A loop item is lent in the form the list accessor returns, in a closed frame and in a generic callable's open
/// template alike, and an item of the element's own type is a copy.
#[test]
fn a_lent_loop_item_has_the_form_its_list_accessor_returns() -> Result<(), String> {
    let parameter = PlanType::Parameter(0, "T".into());
    let elements = [
        PlanType::Applied("crate::MapEntry".into(), vec![parameter.clone(), PlanType::Int]),
        parameter,
        PlanType::Model(0, "Entry".into()),
        PlanType::Enum(0, "Shape".into()),
        PlanType::String,
        PlanType::List(ListLeaf::Int, 1),
        PlanType::Tuple(vec![TupleElement::Int, TupleElement::Int]),
    ];
    for element in elements {
        let lent = slice_element_declaration(&element, &source_span("app.incn", 1, 1))?.return_type;
        assert!(is_shared_item(&lent, &element), "{element:?} lent as {lent:?}");
        assert!(!is_shared_item(&element, &element), "{element:?} copied");
    }
    Ok(())
}

/// `static SETTINGS: Settings`, whose model stores the list `tags`, and `static ITEMS: list[int]`, both guarded.
fn guarded_statics() -> BodyIrModule {
    let mut module = declarations();
    let model = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "Settings",
        SemanticSourceTargetKind::Model,
        incan_semantics_core::HirSourceSpan::new(40, 50),
    );
    let mut settings = nominal(model, "Settings", &[]);
    settings.fields = vec!["tags".into()];
    settings.field_types = vec![list_of(integer())];
    settings.field_public = vec![true];
    module.nominal_declarations.push(settings);
    for (start, name, ty) in [
        (60, "SETTINGS", IncanType::Named("Settings".into())),
        (80, "ITEMS", list_of(integer())),
    ] {
        module.static_declarations.push(StaticDeclaration {
            canonical: CanonicalSymbolId::module_declaration(
                vec!["app".into()],
                name,
                SemanticSourceTargetKind::Static,
                incan_semantics_core::HirSourceSpan::new(start, start + 10),
            ),
            ty,
            initial: StaticInitializer::Computed(Box::new(empty_body(name))),
        });
    }
    module
}

/// Read the static in `slot` of `module`, or the list field it stores.
fn static_read(module: &BodyIrModule, slot: usize, field: Option<&str>) -> Operand {
    let storage = &module.static_declarations[slot];
    let mut place = Place::from_global(GlobalPlace {
        identity: storage.canonical.clone(),
        ty: storage.ty.clone(),
        write_policy: GlobalWritePolicy::Rebindable,
    });
    if let Some(field) = field {
        let owner = module
            .nominal_declarations
            .iter()
            .find(|owner| owner.fields.iter().any(|name| name == field));
        let identity = owner.and_then(|owner| owner.field_identities.first().cloned());
        place.projection.push(PlaceElem::field(field, identity));
    }
    Operand::place(place, OwnershipFact::Clone, false)
}

/// A guarded static's list field is copied under its guard wherever a literal stores it.
#[test]
fn a_literal_declares_the_copy_of_a_guarded_static_field() -> Result<(), String> {
    let mut module = guarded_statics();
    module
        .nominal_declarations
        .last_mut()
        .ok_or("missing model")?
        .field_identities = vec![CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "tags",
        SemanticSourceTargetKind::Field,
        incan_semantics_core::HirSourceSpan::new(42, 46),
    )];
    let tags = || static_read(&module, 0, Some("tags"));
    let one = || Operand::Constant(incan_semantics_core::body_ir::Constant::Int(1));
    let cases = [
        (
            "tuple",
            IncanType::Tuple(vec![integer(), list_of(integer())]),
            Rvalue::Aggregate(
                AggregateKind::Tuple,
                vec![ArgumentElement::One(one()), ArgumentElement::One(tags())],
            ),
        ),
        (
            "list",
            list_of(list_of(integer())),
            Rvalue::Aggregate(AggregateKind::List, vec![ArgumentElement::One(tags())]),
        ),
        (
            "dict",
            generic("Dict".to_owned(), vec![integer(), list_of(integer())]),
            Rvalue::Dict(vec![DictEntry::Pair(one(), Box::new(tags()))]),
        ),
    ];
    for (kind, ty, rvalue) in cases {
        let mut body = function("store");
        let stored = local(&mut body, ty);
        let place = Place::from_local(stored);
        push(&mut body, StatementKind::Assign { place, rvalue });
        let frame = lowered(&module, &body).map_err(|why| format!("{kind}: {why}"))?;
        let copies = declared(&frame)
            .into_iter()
            .filter(|path| *path == "incan_native_runtime::clone_list");
        assert_eq!(copies.count(), 1, "{kind}");
    }
    Ok(())
}

/// A static passed whole is lent to the parameter as the owned copy its guard released, in the bound slot's position.
#[test]
fn a_call_declares_the_loan_of_a_static_argument() -> Result<(), String> {
    let mut module = guarded_statics();
    let mut callee = function("total");
    callee.return_type = integer();
    parameter(&mut callee, "values", list_of(integer()), false);
    parameter(&mut callee, "extra", integer(), false);
    let target = NamedCallableTarget {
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
        canonical: callee.canonical.clone(),
        receiver_type: None,
        trait_arguments: None,
    };
    module.bodies.push(callee);
    let mut caller = function("measure");
    let result = local(&mut caller, integer());
    let args = vec![
        ArgumentElement::One(Operand::Constant(incan_semantics_core::body_ir::Constant::Int(2))),
        ArgumentElement::One(static_read(&module, 1, None)),
    ];
    push(
        &mut caller,
        StatementKind::Call {
            callee: Callee::Function(CallableTarget::Named(target)),
            args,
            destination: Some(Place::from_local(result)),
            may_panic: false,
        },
    );
    let frame = lowered(&module, &caller)?;
    assert_eq!(declared(&frame), ["core::convert::AsRef::as_ref"]);
    Ok(())
}

/// `len(text)` on a `mut text: str` input that the body leaves unchanged borrows the caller's text through the input.
#[test]
fn a_shared_loan_reads_through_an_exclusive_text_input() -> Result<(), String> {
    let text = IncanType::Primitive(IncanPrimitiveType::Str);
    let mut body = function("width");
    let input = parameter(&mut body, "text", text.clone(), true);
    let view = local(&mut body, IncanType::Ref(Box::new(text)));
    push(
        &mut body,
        StatementKind::Assign {
            place: Place::from_local(view),
            rvalue: Rvalue::Use(Operand::place(Place::from_local(input), OwnershipFact::Borrow, false)),
        },
    );
    let frame = lowered(&declarations(), &body)?;
    assert!(
        declared(&frame).is_empty(),
        "the text was copied: {:?}",
        declared(&frame)
    );
    let loans: Vec<_> = frame
        .0
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            incan_mir_plan_native::StatementKind::Assign(_, value) => Some(&value.kind),
            _ => None,
        })
        .filter_map(|value| match value {
            RvalueKind::Borrow(source) => Some(&source.projection),
            _ => None,
        })
        .collect();
    assert_eq!(loans, [&Projection::Deref(PlanType::String)]);
    Ok(())
}

/// `item == key` in a generic body compares a tuple or list instance by the operator's own contract.
#[test]
fn a_generic_comparison_declares_its_structural_instance() -> Result<(), String> {
    let module = declarations();
    let mut body = function("matches");
    body.type_parameters = vec!["K".into()];
    let item = parameter(&mut body, "item", IncanType::TypeVar("K".into()), false);
    let key = parameter(&mut body, "key", IncanType::TypeVar("K".into()), false);
    let equal = local(&mut body, IncanType::Primitive(IncanPrimitiveType::Bool));
    let borrowed = |slot| ArgumentElement::One(Operand::place(Place::from_local(slot), OwnershipFact::Borrow, false));
    push(
        &mut body,
        StatementKind::Call {
            callee: Callee::Method(comparison()),
            args: vec![borrowed(item), borrowed(key)],
            destination: Some(Place::from_local(equal)),
            may_panic: false,
        },
    );
    for (kind, argument, comparison) in [
        (
            "tuple",
            IncanType::Tuple(vec![integer(), integer()]),
            "core::cmp::PartialEq::eq",
        ),
        ("list", list_of(integer()), "incan_native_runtime::equal_list"),
        (
            "text",
            IncanType::Primitive(IncanPrimitiveType::Str),
            "incan_native_runtime::equal_text",
        ),
    ] {
        let arguments = [argument];
        let instance = crate::type_parameters::instantiate(&body, &arguments, &[])?;
        let frame = lowered_for(&module, &instance, &arguments).map_err(|why| format!("{kind}: {why}"))?;
        assert_eq!(declared(&frame), [comparison], "{kind}");
    }
    Ok(())
}

/// The standard `__eq__` slot that `==` selects for a value of a bounded type parameter.
fn comparison() -> MethodTarget {
    MethodTarget {
        name: "__eq__".into(),
        intrinsic_carrier: None,
        operation: None,
        loaf_trait: None,
        trait_arguments: None,
        canonical: Some(CanonicalSymbolId::module_declaration(
            vec!["std".into(), "derives".into(), "comparison".into()],
            "__eq__",
            SemanticSourceTargetKind::Method,
            incan_semantics_core::HirSourceSpan::new(1, 2),
        )),
        type_args: Vec::new(),
        native_trait_delegation: None,
        binding: ArgumentBinding::Resolved {
            arguments: vec![BoundArgument {
                slot: 0,
                written_position: 0,
            }],
            defaulted_slots: Vec::new(),
        },
    }
}
