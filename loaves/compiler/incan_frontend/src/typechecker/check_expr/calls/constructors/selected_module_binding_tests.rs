use super::super::{PublicModuleConstructorContext, ResolvedCallSite};
use super::TypeChecker;
use crate::ast::{Declaration, Expr, Program, Statement};
use crate::symbols::ResolvedType;

/// Parse the provider and consumer independently so the consumer has no accidental lexical owner binding.
fn parse_module(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// A constructor rejects both spread forms and still checks their operands, including on default-only models.
#[test]
fn constructor_unpacks_are_refused_at_the_operand() -> Result<(), Box<dyn std::error::Error>> {
    for (unpack, value) in [("*", "(7,)"), ("**", "{\"first\": 7}"), ("**", "missing")] {
        let source =
            format!("model Holder:\n    first: int = 9\n\ndef main() -> None:\n    value = Holder({unpack}{value})\n");
        let errors = TypeChecker::new()
            .check_test_program(&parse_module(&source)?)
            .err()
            .ok_or("expected the constructor to refuse a spread")?;
        assert!(
            errors.iter().any(|error| {
                error.message.contains(&format!("Cannot use `{unpack}` unpacking"))
                    && source.get(error.span.start..error.span.end) == Some(value)
            }),
            "{errors:?}"
        );
        assert_eq!(errors.len(), if value == "missing" { 2 } else { 1 }, "{errors:?}");
        if value == "missing" {
            assert!(errors.iter().any(|error| error.message == "Unknown symbol 'missing'"));
        }
    }
    Ok(())
}

/// Module resolution supplies the exact declaration; constructor checking must retain its slots without a second
/// lexical lookup.
#[test]
fn qualified_generic_constructor_retains_selected_owner_and_field_slots() -> Result<(), Box<dyn std::error::Error>> {
    let provider_source = "pub model Order:\n    pub index: int = 9\n\npub model Holder[T]:\n    pub first: T\n    pub middle: Order = Order()\n    pub last: str = \"default\"\n";
    for (route, checker) in crate::typechecker::ownership_contracts::tests::one_type::consumer_checkers(
        provider_source,
        "from views import Holder\n\ndef main() -> None:\n    value = Holder[int](last=\"tail\", first=7)\n",
    )? {
        assert!(checker.errors.is_empty(), "{route}: {:?}", checker.errors);
    }
    let provider = parse_module(provider_source)?;
    let mut provider_checker = TypeChecker::new();
    provider_checker.set_current_module_path(Some(vec!["shapes".to_owned()]));
    provider_checker
        .check_test_program(&provider)
        .map_err(|errors| format!("{errors:?}"))?;
    let declaration = provider_checker
        .lookup_type_info("Holder")
        .cloned()
        .ok_or("missing provider model")?;
    let owner = provider_checker
        .symbols
        .lookup("Holder")
        .and_then(|id| provider_checker.symbols.identity_of(id))
        .cloned()
        .ok_or("missing canonical model owner")?;
    let carrier = incan_semantics_core::body_ir::nominal_carrier_key(&owner).ok_or("missing nominal carrier")?;

    let consumer = parse_module("def main() -> None:\n    value = shapes.Holder[int](last=\"tail\", first=7)\n")?;
    let Declaration::Function(function) = &consumer.declarations.first().ok_or("missing consumer function")?.node
    else {
        return Err("expected a consumer function".into());
    };
    let Statement::Assignment(assignment) = &function.body.first().ok_or("missing constructor assignment")?.node else {
        return Err("expected a constructor assignment".into());
    };
    let Expr::Call(callee, type_args, arguments) = &assignment.value.node else {
        return Err("expected a module-qualified constructor call".into());
    };
    let span = assignment.value.span;
    assert!(matches!(callee.bracket_callee(), Some((_, head)) if matches!(head.node, Expr::Field(..))));
    let canonical_name = "pub::shapes::Holder";
    let mut checker = TypeChecker::new();
    assert!(checker.lookup_type_info(canonical_name).is_none());
    checker.type_info.record_resolved_identity(span, owner.clone());
    let result = checker.check_public_module_type_constructor_call(
        PublicModuleConstructorContext {
            display_name: "shapes.Holder",
            canonical_name,
            type_info: &declaration,
        },
        ResolvedCallSite {
            callee_span: Some(span),
            type_args,
            args: arguments,
            span,
            expected_return_ty: None,
        },
    );
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    assert_eq!(result, ResolvedType::Generic(carrier, vec![ResolvedType::Int]));
    assert_eq!(checker.type_info.resolved_identity(span), Some(&owner));
    let binding = checker
        .type_info
        .body_ir_constructor_field_binding(span)
        .ok_or("missing checked field slots")?;
    assert_eq!(binding.argument_slots, vec![2, 0]);
    assert_eq!(binding.defaulted_slots, vec![1]);
    assert_eq!(binding.field_count, 3);
    Ok(())
}

const LABELS: &str = "pub type Label = newtype str:\n    def from_underlying(value: str) -> Result[Label, ValidationError]:\n        if len(value) == 0:\n            return Err(ValidationError(\"empty label\"))\n        return Ok(Label(value))\n\n    pub def text(self) -> str:\n        return self.0\n";

/// What checking records for one newtype construction in a consumer of `labels`.
struct CheckedConstruction {
    slots: (Vec<usize>, usize),
    marked_as_type_name: bool,
    /// The construction facts recorded for each declaration named `Label`, with whether it has a checked hook.
    label_facts: Vec<(incan_semantics_core::CanonicalSymbolId, bool)>,
}

/// Check `call` in a consumer of `labels` that starts with `prelude`, and read what lowering will consume.
fn check_construction(prelude: &str, call: &str) -> Result<CheckedConstruction, Box<dyn std::error::Error>> {
    let labels = parse_module(LABELS)?;
    let consumer = parse_module(&format!("{prelude}\n\ndef main() -> None:\n    value = {call}\n"))?;
    let Declaration::Function(function) = &consumer.declarations.last().ok_or("missing consumer function")?.node else {
        return Err("expected a consumer function".into());
    };
    let Statement::Assignment(assignment) = &function.body.first().ok_or("missing construction")?.node else {
        return Err("expected a construction assignment".into());
    };
    let span = assignment.value.span;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program_with_imports(&consumer, &[("labels", &labels)])
        .map_err(|errors| format!("{errors:?}"))?;
    let binding = checker
        .type_info
        .body_ir_constructor_field_binding(span)
        .ok_or("missing checked field slots")?;
    let label_facts = checker
        .type_info
        .declarations
        .newtype_construction
        .iter()
        .filter(|(identity, _)| identity.declaration_name == "Label")
        .map(|(identity, facts)| (identity.clone(), facts.checked_constructor.is_some()))
        .collect();
    Ok(CheckedConstruction {
        slots: (binding.argument_slots.clone(), binding.field_count),
        marked_as_type_name: checker.type_info.ident_kind(span).is_some(),
        label_facts,
    })
}

/// A newtype constructed through its module path records the one field slot lowering builds it from, as the same
/// construction through the imported name does, and both spellings read one set of construction facts keyed by the
/// declaration (#3852). The construction's span is not marked as a type name.
#[test]
fn qualified_newtype_constructor_reads_its_declaration_facts() -> Result<(), Box<dyn std::error::Error>> {
    let by_path = check_construction("import labels", "labels.Label(\"a\")")?;
    let by_name = check_construction("from labels import Label", "Label(\"a\")")?;
    assert_eq!(by_path.slots, (vec![0], 1));
    assert_eq!(by_path.slots, by_name.slots);
    assert!(!by_path.marked_as_type_name);
    let [(path_identity, true)] = by_path.label_facts.as_slice() else {
        return Err(format!(
            "expected one checked Label declaration, found {:?}",
            by_path.label_facts
        )
        .into());
    };
    assert_eq!(by_path.label_facts, by_name.label_facts);
    assert_eq!(
        path_identity.kind,
        incan_semantics_core::SemanticSourceTargetKind::Newtype
    );
    Ok(())
}

/// A local newtype named like the one reached through the module path keeps facts of its own (#3852).
#[test]
fn same_named_newtypes_keep_separate_construction_facts() -> Result<(), Box<dyn std::error::Error>> {
    let checked = check_construction("import labels\n\ntype Label = newtype int", "labels.Label(\"a\")")?;
    assert_eq!(checked.label_facts.len(), 2, "{:?}", checked.label_facts);
    let hooks = checked.label_facts.iter().filter(|(_, hook)| *hook).count();
    assert_eq!(hooks, 1, "{:?}", checked.label_facts);
    Ok(())
}
