//! A frame another module's plan calls is named by its declaration rather than its span, so moving it keeps its symbol
//! (#3581).

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParam, CallableParamDefault, LocalDecl, LocalId, LocalOrigin, ScopeId,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::classes::function_name;

/// The method `replayed` of `store`'s model `Key`, declared at `start..end`, as a frame of the consumer module `app`.
fn replayed(start: usize, end: usize) -> Body {
    let mut body = empty_body("replayed");
    body.span = HirSourceSpan::new(start, end);
    body.canonical = Some(CanonicalSymbolId {
        namespace: SymbolNamespace::Member,
        origin: SymbolOrigin::Module(vec!["store".into()]),
        declaration_name: "replayed".into(),
        kind: SemanticSourceTargetKind::Method,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, end),
    });
    body.locals.push(LocalDecl {
        id: LocalId(0),
        name: Some("self".into()),
        identity: None,
        ty: IncanType::Named("Key".into()),
        origin: LocalOrigin::Receiver { mutable: false },
        scope: ScopeId(0),
        span: HirSourceSpan::new(start, end),
    });
    body
}

/// The consumer module `app` holding `frames`.
fn consumer(frames: Vec<Body>) -> BodyIrModule {
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = frames;
    module
}

/// An edit above the method moves its span; a caller's reused plan still names the same frame.
#[test]
fn a_moved_method_keeps_its_frame_symbol() {
    let before = consumer(vec![replayed(7624, 7854)]);
    let after = consumer(vec![replayed(7651, 7881)]);
    let named = function_name(&before, &before.bodies[0]);
    assert_eq!(named, function_name(&after, &after.bodies[0]));
    assert!(named.contains("_method") && !named.contains("7624"), "{named}");
}

/// Two frames of one receiver type and name, as a class method and a trait default can be, keep their spans apart.
#[test]
fn same_named_methods_of_one_receiver_keep_their_spans() {
    let module = consumer(vec![replayed(10, 20), replayed(30, 40)]);
    let first = function_name(&module, &module.bodies[0]);
    let second = function_name(&module, &module.bodies[1]);
    assert_ne!(first, second);
    assert!(!first.contains("_method"), "{first}");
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
    assert!(!named.contains("356"), "{named}");
}

/// An instance of `environ`'s overloaded generic `get_as` for `int`, declared at `start..end`, taking `params`.
fn get_as(start: usize, end: usize, params: Vec<CallableParam>) -> Body {
    let mut body = empty_body("get_as_named_3_int");
    body.span = HirSourceSpan::new(start, end);
    body.type_parameters = vec!["T".into()];
    body.canonical = Some(CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["environ".into()]),
        declaration_name: "get_as".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, end),
    });
    body.params = params;
    body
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
        input_access: IncanInputAccess::Inferred,
    }
}

/// Two overloads instantiated with the same type argument keep apart by their parameters, although an instance frame is
/// lowered on request and the other overload is not among the unit's frames when one is named. Moving an overload
/// keeps its symbol.
#[test]
fn overloaded_generic_instances_keep_apart_by_their_parameters() {
    let key = IncanType::Primitive(IncanPrimitiveType::Str);
    let lookup = get_as(4800, 5600, vec![parameter(0, key.clone())]);
    let defaulted = get_as(
        5602,
        6300,
        vec![
            parameter(0, key.clone()),
            parameter(1, IncanType::Primitive(IncanPrimitiveType::Int)),
        ],
    );
    let module = consumer(vec![lookup.clone()]);
    let first = function_name(&module, &lookup);
    assert_ne!(first, function_name(&module, &defaulted));
    let moved = get_as(4900, 5700, vec![parameter(0, key)]);
    assert_eq!(first, function_name(&consumer(vec![moved.clone()]), &moved));
    assert!(first.contains("_named") && !first.contains("4800"), "{first}");
}
