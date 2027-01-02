//! A declared callable is named by its declaration, never by its place in the file: a caller's plan kept after an edit
//! moves the callable, in its own module or another, still names its frame.

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParam, CallableParamDefault, ImplementedTrait, LocalDecl, LocalId, LocalOrigin,
    ScopeId, TraitDefaultInstantiation,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType,
    IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::classes::{function_name, written_function_name};

/// The module `store` holding `frames`, as the unit that declares them.
fn declaring(frames: Vec<Body>) -> BodyIrModule {
    let mut module = BodyIrModule::declarations_only("store".into());
    module.bodies = frames;
    module
}

/// The consumer module `app` holding `frames`.
fn consumer(frames: Vec<Body>) -> BodyIrModule {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = frames;
    module
}

/// The checked identity of `store`'s declaration `name` of `kind` in `namespace`, declared at `start..end`.
fn store_identity(
    name: &str,
    kind: SemanticSourceTargetKind,
    namespace: SymbolNamespace,
    start: usize,
    end: usize,
) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace,
        origin: SymbolOrigin::Module(vec!["store".into()]),
        declaration_name: name.into(),
        kind,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, end),
    }
}

/// The method `replayed` that `owner` of `store` declares at `start..end`, taking `params` and run with a receiver of
/// the type `adopter`.
fn replayed(owner: &str, adopter: &str, start: usize, end: usize, params: Vec<CallableParam>) -> Body {
    let mut body = empty_body("replayed");
    body.span = HirSourceSpan::new(start, end);
    body.decl_id = CompilerNodeId::declaration("store", &format!("{owner}::replayed"));
    body.canonical = Some(store_identity(
        "replayed",
        SemanticSourceTargetKind::Method,
        SymbolNamespace::Member,
        start,
        end,
    ));
    body.locals.push(LocalDecl {
        id: LocalId(0),
        name: Some("self".into()),
        identity: None,
        ty: IncanType::Named(adopter.into()),
        inferred_loan: false,
        origin: LocalOrigin::Receiver { mutable: false },
        scope: ScopeId(0),
        span: HirSourceSpan::new(start, end),
    });
    body.params = params;
    body
}

/// `Key`'s own method `replayed` without parameters, declared at `start..end`.
fn key_replayed(start: usize, end: usize) -> Body {
    replayed("Key", "Key", start, end, Vec::new())
}

/// A required parameter in frame slot `slot` of type `ty`.
fn parameter(slot: u32, ty: IncanType) -> CallableParam {
    CallableParam {
        local: LocalId(slot),
        name: format!("p{slot}"),
        ty,
        kind: IncanCallableParamKind::Normal,
        span: HirSourceSpan::new(0, 10),
        default: CallableParamDefault::Required,
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    }
}

/// The primitive `int` type.
fn int() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Int)
}

/// The primitive `str` type.
fn text() -> IncanType {
    IncanType::Primitive(IncanPrimitiveType::Str)
}

/// An edit above a method moves it; the plan of a caller in its own module or another, kept because the caller's text
/// is unchanged, still names the same frame.
#[test]
fn a_moved_method_keeps_its_frame_symbol() {
    for unit in [declaring, consumer] {
        let before = unit(vec![key_replayed(7624, 7854)]);
        let after = unit(vec![key_replayed(7651, 7881)]);
        let named = function_name(&before, &before.bodies[0]);
        assert_eq!(named, function_name(&after, &after.bodies[0]));
        assert!(named.contains("_receiver") && named.contains("_adopter"), "{named}");
        assert!(!named.contains("7624") && !named.contains("7854"), "{named}");
    }
}

/// Two overloads of one method keep apart by their parameter types, and each keeps its name when the other is
/// removed, so adding or removing an overload renames no other frame.
#[test]
fn overloads_of_a_method_keep_apart_by_their_parameter_types() {
    let by_number = replayed("Key", "Key", 10, 20, vec![parameter(1, int())]);
    let by_word = replayed("Key", "Key", 30, 40, vec![parameter(1, text())]);
    for unit in [declaring, consumer] {
        let both = unit(vec![by_number.clone(), by_word.clone()]);
        let number = function_name(&both, &both.bodies[0]);
        assert_ne!(number, function_name(&both, &both.bodies[1]));
        let alone = unit(vec![by_number.clone()]);
        assert_eq!(number, function_name(&alone, &alone.bodies[0]));
    }
}

/// A type implementing one generic trait for two type arguments that show only in the return type has two methods of
/// one name and the same parameters; their return types keep them apart.
#[test]
fn methods_of_two_instantiations_of_one_trait_keep_apart() {
    let mut unsigned = replayed("Key", "Key", 10, 20, vec![parameter(1, int())]);
    unsigned.return_type = int();
    let mut signed = replayed("Key", "Key", 30, 40, vec![parameter(1, int())]);
    signed.return_type = text();
    for unit in [declaring, consumer] {
        let both = unit(vec![unsigned.clone(), signed.clone()]);
        assert_ne!(
            function_name(&both, &both.bodies[0]),
            function_name(&both, &both.bodies[1])
        );
    }
}

/// `store`'s generic trait `Tag`, declared at `start..`, applied to `argument`.
fn tag(start: usize, argument: IncanType) -> ImplementedTrait {
    ImplementedTrait {
        trait_identity: store_identity(
            "Tag",
            SemanticSourceTargetKind::Trait,
            SymbolNamespace::OrdinaryLexical,
            start,
            start + 40,
        ),
        arguments: vec![argument],
    }
}

/// `Key`'s method `replayed` without parameters, declared at `start..`, implementing `Tag` declared at `tagged..` for
/// `argument`.
fn labeled(start: usize, tagged: usize, argument: IncanType) -> Body {
    let mut body = replayed("Key", "Key", start, start + 10, Vec::new());
    body.implements = vec![tag(tagged, argument)];
    body
}

/// Two methods of one name and signature that implement two instantiations of one generic trait keep apart by the
/// instantiation each implements. An edit that moves them, or the trait, renames neither.
#[test]
fn methods_of_one_signature_implementing_two_instantiations_of_one_trait_keep_apart() {
    for unit in [declaring, consumer] {
        let before = unit(vec![labeled(100, 0, int()), labeled(200, 0, text())]);
        let after = unit(vec![labeled(150, 20, int()), labeled(250, 20, text())]);
        let number = function_name(&before, &before.bodies[0]);
        assert_ne!(number, function_name(&before, &before.bodies[1]));
        assert_eq!(number, function_name(&after, &after.bodies[0]));
        assert!(number.contains("_implements"), "{number}");
    }
}

/// A trait default `replayed` of `trait_name`, declared at `start..end` and run for `adopter`.
fn trait_default(trait_name: &str, adopter: &str, start: usize, end: usize) -> Body {
    let mut body = replayed(trait_name, adopter, start, end, Vec::new());
    body.trait_default_instantiation = Some(TraitDefaultInstantiation {
        receiver_type: IncanType::Named(adopter.into()),
        arguments: Vec::new(),
    });
    body
}

/// A trait default runs once per adopter, and two traits one type adopts can each declare a default of one name and
/// signature: the trait and the adopter keep all of these frames apart.
#[test]
fn trait_defaults_keep_apart_by_trait_and_adopter() {
    let frames = vec![
        trait_default("Labeled", "Size", 10, 20),
        trait_default("Labeled", "Tint", 10, 20),
        trait_default("Ordered", "Size", 30, 40),
    ];
    for unit in [declaring, consumer] {
        let module = unit(frames.clone());
        let names: Vec<String> = module.bodies.iter().map(|body| function_name(&module, body)).collect();
        assert_ne!(names[0], names[1]);
        assert_ne!(names[0], names[2]);
        assert_ne!(names[1], names[2]);
    }
}

/// The static method `fresh` of `store`'s model `owner`, declared at `start..end`: a method frame without a receiver.
fn fresh(owner: &str, start: usize, end: usize) -> Body {
    let mut body = empty_body("fresh");
    body.span = HirSourceSpan::new(start, end);
    body.decl_id = CompilerNodeId::declaration("store", &format!("{owner}::fresh"));
    body.canonical = Some(store_identity(
        "fresh",
        SemanticSourceTargetKind::Method,
        SymbolNamespace::Member,
        start,
        end,
    ));
    body
}

/// A static method has no receiver to name it by; its owner and signature keep its symbol when an edit moves it, for
/// a caller in its own module and for one in another.
#[test]
fn a_moved_static_method_keeps_its_frame_symbol() {
    for unit in [declaring, consumer] {
        let before = unit(vec![fresh("Key", 7624, 7854)]);
        let after = unit(vec![fresh("Key", 7651, 7881)]);
        let named = function_name(&before, &before.bodies[0]);
        assert_eq!(named, function_name(&after, &after.bodies[0]));
        assert!(named.contains("_static") && !named.contains("7624"), "{named}");
    }
}

/// Static methods of one name on two types of a module keep apart by their owners.
#[test]
fn static_methods_of_two_owners_keep_apart() {
    let module = declaring(vec![fresh("Key", 10, 20), fresh("Lock", 30, 40)]);
    let key = function_name(&module, &module.bodies[0]);
    assert_ne!(key, function_name(&module, &module.bodies[1]));
    assert!(key.contains("_static"), "{key}");
}

/// The free function `pick` of `store`, declared at `start..end` and taking `params`.
fn pick(start: usize, end: usize, params: Vec<CallableParam>) -> Body {
    let mut body = empty_body("pick");
    body.span = HirSourceSpan::new(start, end);
    body.canonical = Some(store_identity(
        "pick",
        SemanticSourceTargetKind::Function,
        SymbolNamespace::OrdinaryLexical,
        start,
        end,
    ));
    body.params = params;
    body
}

/// A free function no other shares a name with keeps its source name in its own module; overloads are named by their
/// parameter types there, and in another module every free function is, so no overload is renamed by a move or by
/// which of its siblings a unit lowers.
#[test]
fn free_function_overloads_keep_apart_by_their_parameter_types() {
    assert_eq!(
        function_name(&declaring(vec![pick(10, 20, Vec::new())]), &pick(10, 20, Vec::new())),
        "pick"
    );
    let by_number = pick(10, 20, vec![parameter(0, int())]);
    let by_word = pick(30, 40, vec![parameter(0, text())]);
    let own = declaring(vec![by_number.clone(), by_word.clone()]);
    let number = function_name(&own, &by_number);
    assert!(number.starts_with("__incan_body_overload"), "{number}");
    assert_ne!(number, function_name(&own, &by_word));
    let moved = pick(50, 60, vec![parameter(0, int())]);
    assert_eq!(
        number,
        function_name(&declaring(vec![moved.clone(), by_word.clone()]), &moved)
    );
    let elsewhere = function_name(&consumer(vec![by_number.clone()]), &by_number);
    assert_eq!(
        elsewhere,
        function_name(&consumer(vec![by_number.clone(), by_word]), &by_number)
    );
    assert!(elsewhere.contains("_named"), "{elsewhere}");
}

/// The partial `get` of `store`, bound at `start..end` and taking a `str` path.
fn preset(start: usize, end: usize) -> Body {
    let mut body = empty_body("get");
    body.span = HirSourceSpan::new(start, end);
    body.canonical = Some(store_identity(
        "get",
        SemanticSourceTargetKind::Partial,
        SymbolNamespace::OrdinaryLexical,
        start,
        end,
    ));
    body.params = vec![parameter(0, text())];
    body
}

/// A partial is named by its declaration like a free function: by its source name in its own module, and by its
/// module, name and parameter types in another, so a caller of a partial an edit moved still names its frame.
#[test]
fn a_moved_partial_keeps_its_frame_symbol() {
    assert_eq!(
        function_name(&declaring(vec![preset(7624, 7854)]), &preset(7624, 7854)),
        "get"
    );
    let before = consumer(vec![preset(7624, 7854)]);
    let after = consumer(vec![preset(7651, 7881)]);
    let named = function_name(&before, &before.bodies[0]);
    assert_eq!(named, function_name(&after, &after.bodies[0]));
    assert!(named.contains("_named") && !named.contains("7624"), "{named}");
}

/// An instance of `error_text`'s generic `json_result`, declared at `start..end`, as a frame of the consumer `app`.
fn json_result(start: usize, end: usize) -> Body {
    let mut body = empty_body("json_result_named_3_int");
    body.span = HirSourceSpan::new(start, end);
    body.type_parameters = vec!["T".into()];
    body.canonical = Some(CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["error_text".into()]),
        declaration_name: "json_result".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, end),
    });
    body
}

/// An edit above a generic function moves it; its instance keeps the frame symbol its callers' plans name.
#[test]
fn a_moved_generic_instance_keeps_its_frame_symbol() {
    let before = consumer(vec![json_result(356, 600)]);
    let after = consumer(vec![json_result(722, 961)]);
    let named = function_name(&before, &before.bodies[0]);
    assert_eq!(named, function_name(&after, &after.bodies[0]));
    assert!(named.ends_with("_named_3_int") && !named.contains("356"), "{named}");
}

/// A Rust crate that shares the unit declares a function of another module before its body is checked, so the written
/// signature alone gives the name its frame has.
#[test]
fn a_written_signature_names_the_frame_of_another_module() -> Result<(), &'static str> {
    let module = consumer(vec![pick(10, 20, vec![parameter(1, int()), parameter(2, text())])]);
    let body = &module.bodies[0];
    let identity = body.canonical.as_ref().ok_or("the function has no identity")?;
    let parameters = [int(), text()];
    let written = written_function_name(identity, &parameters, &body.return_type);
    assert_eq!(written, Some(function_name(&module, body)));
    Ok(())
}
