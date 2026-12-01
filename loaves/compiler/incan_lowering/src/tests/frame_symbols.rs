//! A frame another module's plan calls is named by its declaration rather than its span, so moving it keeps its symbol
//! (#3581).

use incan_semantics_core::body_ir::{Body, BodyIrModule, LocalDecl, LocalId, LocalOrigin, ScopeId};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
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
