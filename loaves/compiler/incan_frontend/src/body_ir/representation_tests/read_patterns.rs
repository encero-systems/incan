use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir, checked_seed};

/// A match's payload ownership constrains its subject, not an unrelated model read inside the same arm. Moving a
/// payload out must keep the subject owned while the independently observed dictionary can still be borrowed.
#[test]
fn enum_match_keeps_unrelated_inputs_shared() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Dictionary:
    values: list[str]
enum Node:
    Scalar(str)
    Other

def inspect(node: Node, dictionary: Dictionary) -> int:
    match node:
        Node.Scalar(name) => return len(name) + len(dictionary.values)
        Node.Other => return len(dictionary.values)
    return 0

def take(node: Node, dictionary: Dictionary) -> str:
    match node:
        Node.Scalar(name) =>
            assert len(dictionary.values) >= 0
            return name
        Node.Other => return ""
    return ""
"#;
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    for name in ["inspect", "take"] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing enum match body")?;
        assert_eq!(
            body.params[1].input_access,
            incan_semantics_core::IncanInputAccess::InferredShared,
            "{name}: {body:#?}"
        );
        if name == "take" {
            assert_eq!(
                body.params[0].input_access,
                incan_semantics_core::IncanInputAccess::Inferred,
                "transferring the complete non-Copy payload keeps its subject owned: {body:#?}"
            );
        }
    }
    assert_matched_caller_copies()?;
    Ok(())
}

/// Compare actual native copies for last-use, retained, loop and field callers. A one-string carrier has no extra
/// owned data to copy, so taking it saves its dead caller's payload clone without increasing the other callers' data
/// copies. A wider carrier whose second string stays unused is lent; explicit ownership demonstrates why copying the
/// whole wider value would cost more. Literal construction is excluded by the native copy counter.
fn assert_matched_caller_copies() -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::IncanInputAccess::{Inferred, InferredShared};

    let source = include_str!("../../../tests/fixtures/ownership/matched_payload_callers.incn");
    let module = super::lent_reads::settled(source)?;
    for (name, access) in [("take_node_inferred", Inferred), ("take_wide_inferred", InferredShared)] {
        let body = super::lent_reads::body(&module, name)?;
        assert_eq!(body.params[0].input_access, access, "{name}: {body:#?}");
        assert_eq!(body.params[1].input_access, InferredShared, "{name}: {body:#?}");
    }
    let plan = super::borrowed_plans::lowered(source)?;
    for (mode, counts) in [
        ("node_inferred", [0, 0, 1, 1, 1]),
        ("node_shared", [1, 0, 0, 0, 0]),
        ("wide_inferred", [1, 0, 0, 0, 0]),
        ("wide_shared", [1, 0, 0, 0, 0]),
        ("wide_owned", [1, 0, 1, 1, 1]),
    ] {
        for (frame, expected) in ["take", "dead", "retained", "loop", "field"].into_iter().zip(counts) {
            let name = format!("{frame}_{mode}");
            assert_eq!(
                super::consumed_payloads::native_clone_calls(&plan, &name)?,
                expected,
                "{name}"
            );
            let function = plan
                .functions
                .iter()
                .find(|function| function.name == name)
                .ok_or("missing caller")?;
            let carrier_copies = function
                .blocks
                .iter()
                .filter(|block| {
                    matches!(
                        &block.terminator.kind,
                        incan_mir_plan_native::TerminatorKind::Call(callee, ..)
                            if matches!(callee.kind, incan_mir_plan_native::CalleeKind::CloneEnum(..))
                    )
                })
                .count();
            let carrier_expected = if frame != "take" && matches!(mode, "node_inferred" | "wide_owned") {
                expected
            } else {
                0
            };
            assert_eq!(carrier_copies, carrier_expected, "whole carrier: {name}");
        }
    }
    Ok(())
}

/// Closures that observe, store, consume or overlap their captured inputs, passed to error callbacks and calls.
const ERROR_CALLBACK_SOURCE: &str = r#"
class Cursor:
    items: list[int]
    index: int = 0
    pub def peek(self) -> int:
        return self.items[self.index]
    pub def take(mut self) -> int:
        value = self.items[self.index]
        self.index += 1
        return value
model Shape:
    identity: str
    metadata: list[str]
model Field:
    shape: Shape

def parser(mut cursor: Cursor, outcome: Result[int, str]) -> Result[int, str]:
    outcome.map_err((_) => f"at {cursor.peek()}")?
    return Ok(cursor.take())

def read_field(field: Field, outcome: Result[int, str]) -> Result[int, str]:
    return outcome.map_err((error) => f"{field.shape.identity}: {error}")

def retained(field: Field) -> int:
    callback = () => len(field.shape.metadata)
    return callback()

def alias_result(field: Field, outcome: Result[int, str]) -> Result[int, tuple[str, str]]:
    label = field.shape.identity
    result = outcome.map_err((error) => (label.clone(), error))
    assert len(label) >= 0
    return result

def take_field(field: Field) -> Field:
    return field

def through_owned(field: Field) -> str:
    return take_field(field).shape.identity

def dependent(field: Field, outcome: Result[int, str]) -> Result[int, str]:
    return outcome.map_err((_) => through_owned(field))

def returned(field: Field, outcome: Result[int, str]) -> Result[int, Field]:
    return outcome.map_err((_) => field)

def store_text(text: str) -> list[str]:
    return [text]

def text_message(error: str, text: str) -> str:
    stored = store_text(text)
    return error + str(len(stored))

def field_dependent(field: Field, outcome: Result[int, str]) -> Result[int, str]:
    return outcome.map_err((error) => text_message(error, field.shape.identity))

def invoke(callback: Callable[(str) -> str]) -> str:
    return callback("invalid")

class Runner:
    pub def map_err(self, callback: Callable[(str) -> str]) -> str:
        return callback("invalid")

def direct(field: Field) -> str:
    return invoke((error) => f"{field.shape.identity}: {error}")

def method(field: Field, runner: Runner) -> str:
    return runner.map_err((error) => f"{field.shape.identity}: {error}")

def advance(mut cursor: Cursor, callback: Callable[() -> int]) -> int:
    cursor.take()
    return callback()

def overlap(mut cursor: Cursor) -> int:
    return advance(cursor, () => cursor.peek())

"#;

/// An immediate error callback, and a closure its body only calls, borrow the input they only observe, one that stores
/// only a copied field included. A callback that consumes its capture, or whose capture overlaps a changed argument,
/// keeps it owned. A cloned alias result reads its deferred capture slot and restores the enclosing alias afterward.
#[test]
fn immediate_error_callbacks_borrow_read_only_captures() -> Result<(), Box<dyn std::error::Error>> {
    let source = ERROR_CALLBACK_SOURCE;
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    for name in [
        "parser",
        "read_field",
        "direct",
        "method",
        "overlap",
        "retained",
        "dependent",
        "returned",
        "field_dependent",
        "alias_result",
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing callback body")?;
        let (captures, closure) = body
            .block
            .stmts
            .iter()
            .find_map(|statement| match &statement.kind {
                bir::StatementKind::Assign {
                    rvalue:
                        bir::Rvalue::Closure {
                            captured_operands,
                            body,
                            ..
                        },
                    ..
                } => Some((captured_operands, body)),
                _ => None,
            })
            .ok_or("missing closure capture")?;
        let Some(bir::Operand::Place(capture)) = captures.first() else {
            return Err("missing captured source place".into());
        };
        if name == "alias_result" {
            let local = closure.capture_locals.first().ok_or("missing captured alias slot")?;
            let deferred = format!("{closure:?}");
            assert!(deferred.contains(&format!("root: Local({local:?})")), "{deferred}");
            let outer = body.params[0].local;
            assert!(!deferred.contains(&format!("root: Local({outer:?})")), "{deferred}");
        }
        if matches!(
            name,
            "parser" | "read_field" | "direct" | "method" | "retained" | "field_dependent" | "alias_result"
        ) {
            assert_eq!(capture.fact, bir::OwnershipFact::Borrow, "{name}: {body:#?}");
            assert!(!capture.last_use);
        } else {
            assert_ne!(
                capture.fact,
                bir::OwnershipFact::Borrow,
                "consuming or overlapping closure changed: {body:#?}"
            );
        }
        if matches!(
            name,
            "read_field" | "direct" | "method" | "retained" | "field_dependent" | "alias_result"
        ) {
            assert_eq!(
                body.params[0].input_access,
                incan_semantics_core::IncanInputAccess::InferredShared,
                "{body:#?}"
            );
        } else if name != "parser" {
            assert_eq!(
                body.params[0].input_access,
                incan_semantics_core::IncanInputAccess::Inferred,
                "{name}: {body:#?}"
            );
        }
    }
    Ok(())
}

/// Copy projections remain reads inside value wrappers; a wrapper containing an owner still needs that owner.
#[test]
fn wrapped_scalar_projections_keep_inputs_shared() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Packet:
    value: int
    slots: dict[str, int]
    metadata: list[str]

def ok_field(packet: Packet) -> Result[int, str]:
    return Ok(packet.value)
def err_field(packet: Packet) -> Result[int, int]:
    return Err(packet.value)
def some_field(packet: Packet) -> Option[int]:
    return Some(packet.value)
def ok_index(packet: Packet) -> Result[int, str]:
    return Ok(packet.slots["key"])
def plain_field(packet: Packet) -> int:
    return packet.value

def whole_ok(packet: Packet) -> Result[Packet, str]:
    return Ok(packet)
def whole_some(packet: Packet) -> Option[Packet]:
    return Some(packet)
def owned_ok(packet: Packet) -> Result[list[str], str]:
    return Ok(packet.metadata)
def owned_err(packet: Packet) -> Result[int, list[str]]:
    return Err(packet.metadata)
def owned_some(packet: Packet) -> Option[list[str]]:
    return Some(packet.metadata)
"#;
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    for (name, expected) in [
        ("ok_field", incan_semantics_core::IncanInputAccess::InferredShared),
        ("err_field", incan_semantics_core::IncanInputAccess::InferredShared),
        ("some_field", incan_semantics_core::IncanInputAccess::InferredShared),
        ("ok_index", incan_semantics_core::IncanInputAccess::InferredShared),
        ("plain_field", incan_semantics_core::IncanInputAccess::InferredShared),
        ("whole_ok", incan_semantics_core::IncanInputAccess::Inferred),
        ("whole_some", incan_semantics_core::IncanInputAccess::Inferred),
        ("owned_ok", incan_semantics_core::IncanInputAccess::InferredShared),
        ("owned_err", incan_semantics_core::IncanInputAccess::InferredShared),
        ("owned_some", incan_semantics_core::IncanInputAccess::InferredShared),
    ] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing wrapper body")?;
        assert_eq!(body.params[0].input_access, expected, "{name}: {body:#?}");
    }
    Ok(())
}

/// Producer namespaces survive checker reset and lowering without changing canonical compiler identities.
pub(super) fn assert_declared_record_namespace() -> Result<(), Box<dyn std::error::Error>> {
    let source = "pub model Value:\n    pub number: int\npub enum Choice:\n    Number(int)\n    Empty\npub class Resource:\n    pub number: int\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let declared = incan_semantics_core::record_identity::RecordPackageIdentity {
        registry_id: "sha256:3d7781b11f6b80f950bab17238cffa7c1f77b5e1f0e0dbbaa656149d9ffbffb0".to_owned(),
        scoped_name: "example/catalog".to_owned(),
    };
    let mut original_identities = None;
    for package in [None, Some(declared)] {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["records".to_owned()]));
        checker.set_current_package_identity(Some("example/catalog".to_owned()));
        checker.set_record_package_identity(package.clone());
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let facts = checker.into_type_info();
        if let Some(original) = &original_identities {
            assert_eq!(&facts.declarations.declaration_identities, original);
        } else {
            original_identities = Some(facts.declarations.declaration_identities.clone());
        }
        let providers = ProviderOperationCatalog::new();
        let context = BodyIrContext {
            modules: crate::body_ir::ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: Some("example/catalog"),
            include_inline_tests: false,
            stored_callable_contracts: None,
        };
        let seed = super::build_module_seed(&program, &["records".to_owned()], &facts, &context);
        let model = seed
            .nominal_declarations
            .iter()
            .find(|owner| owner.canonical.declaration_name == "Value")
            .ok_or("missing model")?;
        assert_eq!(model.record_package_identity, package);
        let class = seed
            .nominal_declarations
            .iter()
            .find(|owner| owner.canonical.declaration_name == "Resource")
            .ok_or("missing class")?;
        assert!(class.record_package_identity.is_none());
        let choice = seed
            .enum_declarations
            .iter()
            .find(|owner| owner.canonical.declaration_name == "Choice")
            .ok_or("missing enum")?;
        assert_eq!(choice.record_package_identity, package);
    }
    Ok(())
}

/// A plain implementation inherits the explicit trait input contract before its body and callers are checked.
#[test]
fn trait_implementation_inherits_explicit_input_contract() -> Result<(), Box<dyn std::error::Error>> {
    for (mode, access) in [
        ("Borrowed", incan_semantics_core::IncanInputAccess::Shared),
        ("BorrowedMut", incan_semantics_core::IncanInputAccess::Exclusive),
        ("Owned", incan_semantics_core::IncanInputAccess::Owned),
    ] {
        let source = format!(
            "trait Observe:\n    def observe[T](self, value: {mode}[T]) -> None:\n        pass\nclass Observer with Observe:\n    def observe[T](self, value: T) -> None:\n        pass\n"
        );
        let (program, facts, seed) = checked_seed(&source)?;
        let crate::ast::Declaration::Class(owner) = &program.declarations[1].node else {
            return Err("missing Observer class".into());
        };
        let span = owner.methods[0].span;
        let body = seed
            .bodies
            .iter()
            .find(|body| {
                body.canonical
                    .as_ref()
                    .is_some_and(|identity| identity.declaration_span == span)
            })
            .ok_or("missing concrete observe body")?;
        assert_eq!(body.params[1].input_access, access, "{mode}: {body:#?}");
        assert!(
            matches!(body.params[1].ty, incan_semantics_core::IncanType::TypeVar(_)),
            "body type {:?}; binding {:?}; contracts {:?}",
            body.params[1].ty,
            facts.declarations.method_bindings_by_span.get(&span),
            facts.declarations.ownership_contracts
        );
    }
    Ok(())
}

/// An abstract trait declares the input ABI but does not acquire a fabricated executable body.
#[test]
fn abstract_trait_inputs_govern_the_concrete_body() -> Result<(), Box<dyn std::error::Error>> {
    let source = "trait Observe:\n    def observe[T](self, value: Borrowed[T]) -> None: ...\nclass Observer with Observe:\n    def observe[T](self, value: T) -> None:\n        pass\n";
    let (_, _, seed) = checked_seed(source)?;
    assert_eq!(
        seed.bodies.len(),
        1,
        "{:?}",
        seed.bodies.iter().map(|body| &body.name).collect::<Vec<_>>()
    );
    assert_eq!(
        seed.bodies[0].params[1].input_access,
        incan_semantics_core::IncanInputAccess::Shared
    );
    assert!(matches!(
        seed.bodies[0].params[1].ty,
        incan_semantics_core::IncanType::TypeVar(_)
    ));
    Ok(())
}

/// The source checker's conditional result survives executable serialization with declaration-scoped binders;
/// stripping the requirements cannot turn its generic profile into an unconditional source proof.
#[test]
fn generic_result_profile_retains_symbolic_requirement() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"trait Visit:
    def visit[E, W with Sink[E]](self, mut sink: BorrowedMut[W]) -> Result[None, E]:
        pass

trait Sink[E]:
    def feed[V with Visit](mut self, value: Borrowed[V]) -> Result[None, E]:
        return value.visit(self)

class Value with Visit:
    pub count: int
    def visit[E, W with Sink[E]](self, mut sink: W) -> Result[None, E]:
        return Ok(None)

class Reader with Sink[str]:
    pub count: int

def main() -> Result[None, str]:
    value = Value(count=7)
    mut reader = Reader(count=0)
    reader.feed(value)?
    assert value.count == 7
    return Ok(None)
"#;
    let (_, _, seed) = checked_seed(source)?;
    let body = seed
        .bodies
        .iter()
        .find(|body| {
            body.canonical
                .as_ref()
                .is_some_and(|owner| owner.declaration_name == "feed")
        })
        .ok_or("missing generic feed body")?;
    let profile = body
        .checked_input_profile
        .as_ref()
        .ok_or("missing generic input profile")?;
    assert_eq!(profile.version, 3);
    assert_eq!(profile.result_requirements.len(), 1);
    assert_eq!(
        profile.result_requirements[0].1,
        super::IncanType::Generic {
            base: "Result".into(),
            args: vec![
                super::IncanType::Primitive(super::IncanPrimitiveType::Unit),
                super::IncanType::TypeVar("E".into())
            ],
        }
    );
    let decoded = incan_semantics_core::executable_representation::decode_module(
        &incan_semantics_core::executable_representation::encode_module(&seed)?,
    )?;
    let decoded = decoded
        .bodies
        .into_iter()
        .find(|candidate| candidate.canonical == body.canonical)
        .ok_or("publication lost the generic feed body")?;
    assert_eq!(decoded.checked_input_profile, body.checked_input_profile);
    let mut stripped = decoded;
    stripped
        .checked_input_profile
        .as_mut()
        .ok_or("lost profile")?
        .result_requirements
        .clear();
    assert!(stripped.input_profile_gap().is_some());
    Ok(())
}

/// Exact named and owned-list Result obligations survive Body IR publication at the source call anchor. Direct
/// match, builtin map_err and `?` all retain the same conditional input fact instead of inferring independence.
#[test]
fn concrete_result_profile_retains_named_and_owned_list_requirements() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
enum Fault:
    Bad

enum Value:
    Text(str)

def produce_value(seed: Owned[int]) -> Result[Value, Fault]:
    return Ok(Value.Text("value"))

def produce_rows(seed: Owned[int]) -> Result[list[bytes], str]:
    return Ok([b"row"])

def direct(seed: Owned[int]) -> Result[Value, Fault]:
    value = produce_value(seed)?
    return Ok(value)

def mapped(seed: Owned[int]) -> Result[list[bytes], str]:
    rows = produce_rows(seed).map_err((fault) => fault)?
    return Ok(rows)

def matched(seed: Owned[int]) -> int:
    match produce_rows(seed):
        Ok(rows) => return len(rows)
        Err(_) => return 0
"#;
    let (_, _, seed) = checked_seed(source)?;
    for (body_name, call_source) in [
        ("direct", "produce_value(seed)"),
        ("mapped", "produce_rows(seed)"),
        ("matched", "produce_rows(seed)"),
    ] {
        let body = seed
            .bodies
            .iter()
            .find(|body| body.name == body_name)
            .ok_or_else(|| format!("missing {body_name} body"))?;
        let profile = body
            .checked_input_profile
            .as_ref()
            .ok_or_else(|| format!("missing {body_name} profile"))?;
        assert_eq!(profile.version, 4);
        let (anchor, requirement) = profile
            .result_requirements
            .iter()
            .find(|(anchor, _)| source.get(anchor.start..anchor.end) == Some(call_source))
            .ok_or_else(|| format!("missing {body_name} requirement at {call_source}"))?;
        assert_eq!(source.get(anchor.start..anchor.end), Some(call_source));
        assert!(matches!(requirement,
            super::IncanType::Generic { base, args }
                if base == "Result" && args.len() == 2
                    && (body_name == "direct"
                        || matches!(&args[0], super::IncanType::Generic { base, args }
                            if base == "List" && args.as_slice()
                                == [super::IncanType::Primitive(super::IncanPrimitiveType::Bytes)])
                            && args[1] == super::IncanType::Primitive(super::IncanPrimitiveType::Str))
        ));
        if body_name == "direct" {
            let super::IncanType::Generic { args, .. } = requirement else {
                return Err("direct requirement is not Result".into());
            };
            for argument in args {
                let super::IncanType::Named(name) = argument else {
                    return Err("direct nominal requirement lost its Named leaves".into());
                };
                let identity = body
                    .named_type_identities
                    .get(name)
                    .ok_or("direct requirement lost its retained identity")?;
                assert_eq!(
                    bir::nominal_carrier_key(identity).as_deref(),
                    Some(name.as_str()),
                    "direct requirement retained a source alias instead of its canonical carrier"
                );
            }
        }
    }
    Ok(())
}

/// Only an input whose checked type has a shared executable form borrows at entry. A generator that the callee
/// advances keeps its by-value input, while the dictionary a standard method reads and the model, text, bytes and
/// list inputs beside it borrow.
#[test]
fn shared_inputs_require_a_shared_executable_form() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Item:
    label: str

def advance(values: Generator[int], item: Item) -> int:
    mut total = len(item.label)
    for value in values:
        total += value
    return total

def lookup(table: dict[str, int], item: Item, text: str, data: bytes, items: list[int]) -> int:
    match table.get(item.label):
        Some(found) => return found + len(text) + len(data) + len(items)
        None => return 0
"#;
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let inferred = incan_semantics_core::IncanInputAccess::Inferred;
    let shared = incan_semantics_core::IncanInputAccess::InferredShared;
    let expected = vec![
        ("advance", vec![inferred, shared]),
        ("lookup", vec![shared, shared, shared, shared, shared]),
    ];
    let mut actual = Vec::new();
    for (name, _) in &expected {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == *name)
            .ok_or("missing shared-form body")?;
        actual.push((
            *name,
            body.params
                .iter()
                .map(|parameter| parameter.input_access)
                .collect::<Vec<_>>(),
        ));
    }
    assert_eq!(
        actual, expected,
        "only an input with a shared executable form borrows at entry"
    );
    Ok(())
}

/// A parameter its body consumes on any path keeps its by-value input, so a caller's last use moves it; forwarding it
/// to such a callee consumes it too. An explicit clone of a plain parameter at its last use is an unobservable copy,
/// so the body takes the parameter and moves it instead (RFC 129). Only a parameter the body never consumes, on any
/// path, borrows at entry. The model's automatic `Clone` comes from the standard prelude, as in an installed SDK.
#[test]
fn inputs_consumed_on_any_path_keep_their_by_value_input() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Native:
    value: int

model Holder:
    item: Native

def create(item: Native) -> Holder:
    return Holder(item=item)

def make(item: Native) -> Holder:
    return create(item)

def owned_local(item: Native) -> int:
    mut current = item.clone()
    current.value = 1
    return current.value

def store_if(item: Native, enabled: bool) -> Option[Holder]:
    if enabled:
        return Some(Holder(item=item))
    return None

def forward_if(item: Native, enabled: bool) -> Option[Holder]:
    return store_if(item, enabled)

def after_exit(item: Native, enabled: bool) -> Option[Holder]:
    if not enabled:
        return None
    return Some(Holder(item=item))

def read_if(item: Native, enabled: bool) -> int:
    if enabled:
        return item.value
    return 0

def read(item: Native) -> int:
    return item.value
"#;
    let clone = "pub trait Clone:\n    def clone(self) -> Self: ...\n";
    let (_, _, mut module) = super::checked_seed_with_standard(source, "derives.copying", clone)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let inferred = incan_semantics_core::IncanInputAccess::Inferred;
    let shared = incan_semantics_core::IncanInputAccess::InferredShared;
    let expected = vec![
        ("create", inferred),
        ("make", inferred),
        ("owned_local", inferred),
        ("store_if", inferred),
        ("forward_if", inferred),
        ("after_exit", inferred),
        ("read_if", shared),
        ("read", shared),
    ];
    let mut actual = Vec::new();
    for (name, _) in &expected {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == *name)
            .ok_or("missing consumption body")?;
        actual.push((*name, body.params[0].input_access));
    }
    assert_eq!(actual, expected);
    Ok(())
}

/// A published callable's parameters follow the same inference as a private callable's: a parameter its body never
/// consumes is lent, whoever can name the callable. Only a contract the source states overrides that, so a callable
/// that hand-written Rust or another package calls by value says `Owned[T]`.
#[test]
fn published_callables_follow_the_same_inference_unless_the_source_states_a_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Activation:
    snapshot: list[int]

pub def published_clone(activation: Activation) -> list[int]:
    held = activation.snapshot
    return held

def private_clone(activation: Activation) -> list[int]:
    held = activation.snapshot
    return held

pub def published_read(activation: Activation) -> int:
    return len(activation.snapshot)

pub def published_owned(activation: Owned[Activation]) -> int:
    return len(activation.snapshot)

model Reader:
    count: int

    pub def published_method(self, activation: Activation) -> list[int]:
        held = activation.snapshot
        return held

    def private_method(self, activation: Activation) -> list[int]:
        held = activation.snapshot
        return held
"#;
    let (_, _, mut module) = checked_seed(source)?;
    super::shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let owned = incan_semantics_core::IncanInputAccess::Owned;
    let shared = incan_semantics_core::IncanInputAccess::InferredShared;
    let expected = vec![
        ("published_clone", shared),
        ("private_clone", shared),
        ("published_read", shared),
        ("published_owned", owned),
        ("published_method", shared),
        ("private_method", shared),
    ];
    let mut actual = Vec::new();
    for (name, _) in &expected {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == *name)
            .ok_or("missing visibility body")?;
        let input = body.params.last().ok_or("missing visibility input")?;
        actual.push((*name, input.input_access));
    }
    assert_eq!(actual, expected);
    Ok(())
}
