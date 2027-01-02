//! A generated reflection member reads the layout of its type, so the request itself selects a closed generic instance
//! that no local, field or signature of the program names.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, CallableTarget, Callee, Constant, LocalDecl, LocalId,
    LocalOrigin, MethodTarget, NamedCallableTarget, NominalDeclaration, Operand, OwnershipFact, Place, ScopeId,
    Statement, StatementKind, TypeMetadataOperation, TypeMetadataTarget,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
};

use super::bodies::empty_body;
use super::enum_layouts::source_enum;
use super::model_types::nominal;
use crate::RecordedLayouts;
use crate::enum_instances::EnumLayouts;
use crate::native_type_identity::{constructor_index, extend_enum_index};
use crate::nominal_instances::{nominal_symbol, specialize_nominals_with_instances};
use crate::stored_shapes::stored_shape;

/// A declaration of this unit at its own source position.
fn identity(name: &str, kind: SemanticSourceTargetKind, start: usize) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(vec!["app".into()], name, kind, HirSourceSpan::new(start, start + 5))
}

/// A generic declaration over `T` with one field of type `field`, named by its template carrier.
fn template(name: &str, kind: SemanticSourceTargetKind, start: usize, field: IncanType) -> NominalDeclaration {
    let mut declaration = nominal(identity(name, kind, start), name, &[]);
    declaration.type_parameters = vec!["T".into()];
    declaration.type_parameter_count = 1;
    declaration.fields = vec!["value".into()];
    declaration.field_types = vec![field];
    declaration.field_public = vec![true];
    declaration.name = declaration.template_carrier_name();
    declaration
}

/// The open parameter of every template here.
fn open() -> IncanType {
    IncanType::TypeVar("T".into())
}

/// The closed argument of every instance here.
fn integer() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Int)
}

/// `base` applied to one argument.
fn applied(base: &str, argument: IncanType) -> IncanType {
    IncanType::Generic {
        base: base.into(),
        args: vec![argument],
    }
}

/// A source frame at its own position, holding one call for each of `callees`.
fn frame(name: &str, start: usize, callees: Vec<(Callee, Vec<ArgumentElement>)>) -> Body {
    let mut body = empty_body(name);
    body.canonical = Some(identity(name, SemanticSourceTargetKind::Function, start));
    body.direct_call_id = CompilerNodeId::declaration_span("app", start, start + 5);
    let statements = callees.into_iter().map(|(callee, args)| Statement {
        span: body.span,
        kind: StatementKind::Call {
            destination: None,
            callee,
            args,
            may_panic: false,
        },
    });
    std::sync::Arc::make_mut(&mut body.block).stmts = statements.collect();
    body
}

/// A call of the named function `canonical` on `receiver`, with `type_args`.
fn call(canonical: CanonicalSymbolId, receiver: Option<IncanType>, type_args: Vec<IncanType>) -> Callee {
    Callee::Function(CallableTarget::Named(NamedCallableTarget {
        name: canonical.declaration_name.clone(),
        direct_call_id: None,
        builtin: None,
        type_args,
        binding: ArgumentBinding::UnresolvedPositional,
        canonical: Some(canonical),
        receiver_type: receiver,
        trait_arguments: None,
    }))
}

/// `ty.__shape__()`.
fn shape_of(ty: IncanType) -> (Callee, Vec<ArgumentElement>) {
    let member = identity("Owner", SemanticSourceTargetKind::Model, 90)
        .generated_member("__shape__", SemanticSourceTargetKind::Method);
    (call(member, Some(ty), Vec::new()), Vec::new())
}

/// `ty.__fields__()`.
fn fields_of(ty: IncanType) -> (Callee, Vec<ArgumentElement>) {
    let owner = identity("Owner", SemanticSourceTargetKind::Model, 90);
    let target = TypeMetadataTarget {
        member: owner.generated_member("__fields__", SemanticSourceTargetKind::Method),
        owner,
        receiver_type: ty,
        operation: TypeMetadataOperation::Fields,
    };
    (Callee::TypeMetadata(target), Vec::new())
}

/// The generic function `of[T]()`, which returns `T.__shape__()`.
fn shape_of_argument() -> Body {
    let mut of = frame("of", 40, vec![shape_of(open())]);
    of.type_parameters = vec!["T".into()];
    of
}

/// `of[ty]()`.
fn of_type(ty: IncanType) -> (Callee, Vec<ArgumentElement>) {
    let of = identity("of", SemanticSourceTargetKind::Function, 40);
    (call(of, None, vec![ty]), Vec::new())
}

/// The closed layout names `module` holds after specialization, with the module itself.
fn specialized(
    mut module: BodyIrModule,
    recorded: &RecordedLayouts,
) -> Result<(BTreeSet<String>, BodyIrModule), String> {
    let mut templates = constructor_index(&module.nominal_declarations);
    extend_enum_index(&mut templates, &module.enum_declarations);
    let mut enums = EnumLayouts::of_module(&module)?;
    specialize_nominals_with_instances(&templates, &mut module, &mut enums, &mut BTreeMap::new(), recorded)?;
    enums.install(&mut module)?;
    let models = module.nominal_declarations.iter().map(|layout| layout.name.clone());
    let layouts = models.chain(module.enum_declarations.iter().map(|layout| layout.name.clone()));
    Ok((layouts.collect(), module))
}

/// Each reflection request closes exactly the instances it describes, from its statements and from its frame's record.
#[test]
fn a_reflection_request_selects_the_instances_it_describes() -> Result<(), String> {
    let flat = template("Flat", SemanticSourceTargetKind::Model, 10, open());
    let wrapped = template("Wrapped", SemanticSourceTargetKind::Newtype, 20, open());
    let holder = template("Holder", SemanticSourceTargetKind::Model, 30, open());
    let choice = source_enum("Choice", &["T"], vec![open()]);
    let bases = [&flat.name, &wrapped.name, &holder.name, &choice.carrier_name()].map(String::clone);
    let [flat_base, wrapped_base, holder_base, choice_base] = &bases;
    let int = |base: &str| applied(base, integer());
    let symbol = |base: &str, argument: IncanType| nominal_symbol(base, &[argument]);

    // `Holder[T].describe(self)` asks for the shape of `Wrapped[T]`; `main` calls it on a `Holder[int]`.
    let receiver = |ty: IncanType, origin| LocalDecl {
        id: LocalId(0),
        name: Some("value".into()),
        identity: None,
        ty,
        inferred_loan: false,
        origin,
        scope: ScopeId(0),
        span: HirSourceSpan::new(0, 10),
    };
    let mut describe = frame("describe", 50, vec![shape_of(applied(wrapped_base, open()))]);
    let member = holder
        .canonical
        .generated_member("describe", SemanticSourceTargetKind::Method);
    describe.canonical = Some(member.clone());
    describe.locals = vec![receiver(
        applied(holder_base, open()),
        LocalOrigin::Receiver { mutable: false },
    )];
    let describes = Callee::Method(MethodTarget {
        name: "describe".into(),
        intrinsic_carrier: None,
        operation: None,
        loaf_trait: None,
        trait_arguments: None,
        canonical: Some(member),
        type_args: Vec::new(),
        native_trait_delegation: None,
        binding: ArgumentBinding::UnresolvedPositional,
    });
    let held = ArgumentElement::One(Operand::place(
        Place::from_local(LocalId(0)),
        OwnershipFact::Borrow,
        false,
    ));
    // A type token carries the same receiver through the trait slot.
    let token = ArgumentElement::One(Operand::Constant(Constant::TypeToken(int(flat_base))));

    let list = |ty| applied("List", ty);
    let flat_int = symbol(flat_base, integer());
    let choice_flat = symbol(choice_base, int(flat_base));
    let rows = [
        ("model", shape_of(int(flat_base)), None, vec![flat_int.clone()]),
        (
            "newtype",
            shape_of(int(wrapped_base)),
            None,
            vec![symbol(wrapped_base, integer())],
        ),
        (
            "enum",
            shape_of(int(choice_base)),
            None,
            vec![symbol(choice_base, integer())],
        ),
        (
            "payload",
            shape_of(applied(choice_base, int(flat_base))),
            None,
            vec![flat_int.clone(), choice_flat],
        ),
        ("fields", fields_of(int(flat_base)), None, vec![flat_int.clone()]),
        ("argument", of_type(int(flat_base)), None, vec![flat_int.clone()]),
        (
            "enum argument",
            of_type(int(choice_base)),
            None,
            vec![symbol(choice_base, integer())],
        ),
        (
            "list argument",
            of_type(list(int(flat_base))),
            None,
            vec![flat_int.clone()],
        ),
        (
            "method",
            (describes, vec![held]),
            Some(int(holder_base)),
            vec![symbol(holder_base, integer()), symbol(wrapped_base, integer())],
        ),
        ("token", (shape_method(), vec![token]), None, vec![flat_int]),
        ("open", shape_of(applied(flat_base, open())), None, Vec::new()),
    ];
    for (name, request, local, expected) in rows {
        let mut module = BodyIrModule::declarations_only("app".into());
        module.nominal_declarations = vec![flat.clone(), wrapped.clone(), holder.clone()];
        module.enum_declarations = vec![choice.clone()];
        let mut main = frame("main", 60, vec![request]);
        main.locals = local
            .map(|ty| receiver(ty, LocalOrigin::Temporary))
            .into_iter()
            .collect();
        module.bodies = vec![main, shape_of_argument(), describe.clone()];

        let mut recorded = RecordedLayouts::default();
        recorded.record_plan_frames(
            "app",
            Vec::new(),
            crate::namespace_nominal_frames(&module),
            "test".into(),
        )?;
        let mut projected = module.clone();
        projected.bodies = projected.bodies.iter().map(Body::declaration_view).collect();

        let expected: BTreeSet<String> = expected.into_iter().collect();
        assert_eq!(specialized(module, &RecordedLayouts::default())?.0, expected, "{name}");
        assert_eq!(specialized(projected, &recorded)?.0, expected, "{name} from its record");
    }
    Ok(())
}

/// `T.__shape__()` through a method call on a type token.
fn shape_method() -> Callee {
    Callee::Method(MethodTarget {
        name: "__shape__".into(),
        intrinsic_carrier: None,
        operation: None,
        loaf_trait: None,
        trait_arguments: None,
        canonical: Some(
            identity("Owner", SemanticSourceTargetKind::Model, 90)
                .generated_member("__shape__", SemanticSourceTargetKind::Method),
        ),
        type_args: Vec::new(),
        native_trait_delegation: None,
        binding: ArgumentBinding::UnresolvedPositional,
    })
}

/// A container of an instance only the request names has a spelling. It had none while the instance had no layout, and
/// the program printed that as its answer.
#[test]
fn a_requested_container_spells_the_instance_it_holds() -> Result<(), String> {
    let wrapped = template("Wrapped", SemanticSourceTargetKind::Newtype, 20, open());
    let listed = applied("List", applied(&wrapped.name, integer()));
    let mut module = BodyIrModule::declarations_only("app".into());
    module.nominal_declarations = vec![wrapped];
    module.bodies = vec![frame("main", 60, vec![of_type(listed.clone())]), shape_of_argument()];
    let module = specialized(module, &RecordedLayouts::default())?.1;
    let shape = stored_shape(&module, &constructor_index(&module.nominal_declarations), &listed)?;
    assert!(shape.root.spelling.is_some());
    Ok(())
}
