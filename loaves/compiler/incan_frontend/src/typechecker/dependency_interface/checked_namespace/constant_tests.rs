//! Structural constants keep the same values and refusals across local use, fresh row seals and stored rows.

use super::wire::{to_atom, to_cell};
use super::{CheckedNamespaceInterface, NamespaceCell, NamespaceCrumb, TypeChecker};
use crate::ast::{Declaration, Expr, Program, Span, Spanned};
use incan_semantics_core::SemanticRegistryValue as Value;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROVIDER: &str = concat!(
    "pub type Count = newtype int\n\n",
    "pub enum Mode:\n    Ready\n    Busy\n\n",
    "pub model Spec:\n    pub label: str\n    pub enabled: bool\n\n",
    "pub const LATER_NUMBERS: FrozenList[int] = [LATER_NUMBER]\n",
    "pub const LATER_NUMBER: int = 6 * 7\n",
    "pub const NUMBER: int = 6 * 7\n",
    "pub const RATIO: float = 1.5\n",
    "pub const READY: bool = true\n",
    "pub const SUMMARY: str = \"probe\"\n",
    "pub const DATA: bytes = b\"abc\"\n",
    "pub const FORMS: FrozenList[str] = [\"a\", \"b\"]\n",
    "pub const MAPPING: FrozenDict[str, int] = {\"a\": 7}\n",
    "pub const SPEC: Spec = Spec(label=\"checked\", enabled=true)\n",
    "pub const PAIR = (1, 2)\n",
    "pub const SET = {1, 2}\n",
    "pub const ENABLED: bool = not false\n",
    "pub const CALCULATED: str = \"pro\" + \"be\"\n",
    "pub const COUNT: Count = Count(7)\n",
    "pub const EMPTY: Option[int] = None\n",
);

/// Parse a test program without changing any contract fixture.
fn program(source: &str) -> TestResult<Program> {
    let tokens = crate::lexer::lex(source).map_err(|why| format!("{why:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|why| format!("{why:?}"))?)
}

/// Parse an expression in a constant initializer and detach its test-only source anchor for lexical lookup.
fn expression(source: &str) -> TestResult<Spanned<Expr>> {
    let parsed = program(&format!("const CASE = {source}\n"))?;
    let declaration = parsed.declarations.into_iter().next().ok_or("missing expression")?;
    let Declaration::Const(konst) = declaration.node else {
        return Err("expected a const".into());
    };
    let mut value = konst.value;
    value.span = Span::default();
    Ok(value)
}

/// A producer checked under its own module path, including folded scalars and nonstructural but valid constants.
fn checked(source: &Program) -> TestResult<TypeChecker> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["parts".into()]));
    checker.register_dependency_module_path_segments("parts", vec!["parts".into()]);
    checker.check_test_program(source).map_err(|why| format!("{why:?}"))?;
    Ok(checker)
}

/// Use the actual typed Crumb codec, independently of native cell projection roundtrips.
struct Crumb;
impl NamespaceCrumb for Crumb {
    /// Encode the namespace under its declared field identities.
    fn write(&self, root: NamespaceCell) -> Result<Vec<u8>, String> {
        internal_models_native::encode_namespace_interface(&to_atom(root))
    }
    /// Decode the stored row before the frontend admits its schema and invariants.
    fn read(&self, encoded: &[u8]) -> Result<NamespaceCell, String> {
        to_cell(internal_models_native::decode_namespace_interface(encoded)?).map_err(String::from)
    }
}

/// Independent values and refusals for every structural alternative, followed by its actual typed record roundtrip.
fn structural_controls(checker: &TypeChecker, namespace: &CheckedNamespaceInterface) -> TestResult {
    let controls = [
        ("int", "7", "7 + missing", Value::Int(7)),
        ("float", "1.5", "1.5 + missing", Value::Float("1.5".into())),
        ("bool", "true", "true and missing", Value::Bool(true)),
        ("string", "\"text\"", "f\"{missing}\"", Value::String("text".into())),
        ("bytes", "b\"abc\"", "bytes(missing)", Value::Bytes(b"abc".to_vec())),
        ("none", "None", "Some()", Value::None),
        (
            "option",
            "Some(7)",
            "Some(7, 8)",
            Value::Option(Box::new(Value::Int(7))),
        ),
        ("type", "Spec", "missing", Value::Type("Spec".into())),
        (
            "unit enum",
            "Mode.Ready",
            "Mode.Ready()",
            Value::ConstRef(vec!["Mode".into(), "Ready".into()]),
        ),
        (
            "list",
            "[7, 8]",
            "[*FORMS]",
            Value::List(vec![Value::Int(7), Value::Int(8)]),
        ),
        (
            "dictionary",
            "{\"a\": 7}",
            "{**MAPPING}",
            Value::Dict(vec![(Value::String("a".into()), Value::Int(7))]),
        ),
        (
            "newtype",
            "Count(7)",
            "Count(7, 8)",
            Value::Newtype {
                name: "Count".into(),
                value: Box::new(Value::Int(7)),
            },
        ),
        (
            "model",
            "Spec(label=\"text\", enabled=true)",
            "Spec(\"text\", true)",
            Value::Model {
                name: "Spec".into(),
                fields: vec![
                    ("enabled".into(), Value::Bool(true)),
                    ("label".into(), Value::String("text".into())),
                ],
            },
        ),
    ];
    for (kind, accepted, refused, expected) in controls {
        let value = checker
            .registry_structural_value(&expression(accepted)?)
            .map_err(|why| format!("{kind} accepted control: {why}"))?;
        assert_eq!(value, expected, "{kind} checked value");
        assert!(
            checker.registry_structural_value(&expression(refused)?).is_err(),
            "{kind} refused control"
        );
        // Exercise every typed alternative inside the namespace field, including alternatives the ordinary
        // const-initializer grammar cannot publish yet. Each isolated envelope owns a small test-only snapshot.
        let mut row = namespace.clone();
        row.structural_consts.insert("SUMMARY".into(), Arc::new(value));
        let restored = CheckedNamespaceInterface::from_bytes(&row.to_bytes(&Crumb)?, &Crumb)?;
        assert_eq!(
            restored.structural_consts, row.structural_consts,
            "{kind} namespace roundtrip"
        );
        assert_eq!(
            restored.installable()?.registry_consts,
            row.installable()?.registry_consts,
            "{kind} restored installation"
        );
    }
    let other_source = program("pub const NUMBER: int = 99\n")?;
    let Declaration::Const(konst) = &other_source.declarations.first().ok_or("missing control const")?.node else {
        return Err("expected control const".into());
    };
    assert_eq!(checker.registry_const_value(konst, false)?.as_ref(), &Value::Int(99));
    Ok(())
}

/// Every current structural kind has an accepted and a refused expression, and its typed value roundtrips. The source
/// constants then survive an actual namespace encode/decode and both installations without source recovery.
#[test]
fn structural_constant_values_and_refusals_survive_checked_rows() -> TestResult {
    let source = program(PROVIDER)?;
    let mut checker = checked(&source)?;
    assert!(checker.registry_structural_value(&expression("PAIR")?).is_err());
    assert!(checker.registry_structural_value(&expression("SET")?).is_err());
    // ---- One typed namespace, installed fresh and after storage ----
    let rows = CheckedNamespaceInterface::from_checked("parts", &["parts".into()], &source, &checker)?
        .ok_or("expected namespace")?;
    structural_controls(&checker, &rows)?;
    let restored = CheckedNamespaceInterface::from_bytes(&rows.to_bytes(&Crumb)?, &Crumb)?;
    let fresh = checker.seal_current_module_dependency_interface(
        "parts",
        &source,
        crate::module::exported_symbols(&source).into(),
        true,
    );
    assert!(fresh.checked_rows().is_some());
    let installed = restored.installable()?;
    assert_eq!(fresh.registry_consts, installed.registry_consts);
    assert_eq!(fresh.const_witnesses, installed.const_witnesses);
    assert_eq!(fresh.registry_consts.len(), 16);
    assert_eq!(
        rows.structural_consts
            .get("LATER_NUMBERS")
            .ok_or("missing forward reference")?
            .as_ref(),
        &Value::List(vec![Value::Int(42)])
    );
    assert_eq!(
        rows.structural_consts.get("NUMBER").ok_or("missing number")?.as_ref(),
        &Value::Int(42)
    );
    assert_eq!(
        rows.structural_consts.get("SUMMARY").ok_or("missing summary")?.as_ref(),
        &Value::String("probe".into())
    );
    assert_eq!(
        rows.structural_consts.get("FORMS").ok_or("missing forms")?.as_ref(),
        &Value::List(vec![Value::String("a".into()), Value::String("b".into())])
    );
    assert_eq!(
        rows.structural_consts.get("COUNT").ok_or("missing newtype")?.as_ref(),
        &Value::Newtype {
            name: "Count".into(),
            value: Box::new(Value::Int(7))
        }
    );
    assert_eq!(
        rows.structural_consts.get("EMPTY").ok_or("missing none")?.as_ref(),
        &Value::None
    );
    // ---- The importer reads values and refusals without provider source ----
    for (retained, interface) in [(&rows, fresh), (&restored, installed)] {
        let mut consumer = TypeChecker::new();
        consumer.set_current_module_path(Some(vec!["main".into()]));
        consumer.register_dependency_module_path_segments("parts", vec!["parts".into()]);
        consumer.select_dependency_interfaces(vec![Arc::clone(&interface)]);
        let imported = program(
            "from parts import NUMBER, RATIO, READY, SUMMARY, DATA, FORMS, MAPPING, SPEC, PAIR, SET, ENABLED, CALCULATED, LATER_NUMBERS, LATER_NUMBER, COUNT, EMPTY\nfrom parts import SUMMARY as TEXT, PAIR as NONSTRUCTURAL\nimport parts\n",
        )?;
        consumer
            .check_test_program_with_imports(&imported, &[("parts", &program("")?)])
            .map_err(|why| format!("consumer: {why:?}"))?;
        for (name, value) in &retained.structural_consts {
            assert_eq!(
                consumer.registry_structural_value(&expression(name)?)?,
                **value,
                "{name}"
            );
            assert!(Arc::ptr_eq(
                value,
                interface
                    .registry_consts
                    .get(rows.identities.get(name).ok_or("missing identity")?)
                    .ok_or("missing const")?
                    .as_ref()
                    .map_err(Clone::clone)?
            ));
        }
        assert_eq!(
            consumer.registry_structural_value(&expression("TEXT")?)?,
            Value::String("probe".into())
        );
        let mut qualified = expression("parts.SUMMARY")?;
        qualified.span = Span::new(10_000, 10_020);
        consumer.check_expr(&qualified);
        assert!(consumer.errors.is_empty(), "qualified const: {:?}", consumer.errors);
        assert_eq!(
            consumer.registry_structural_value(&qualified)?,
            Value::String("probe".into())
        );
        assert_eq!(
            consumer.registry_structural_value(&expression("NONSTRUCTURAL")?),
            checker.registry_structural_value(&expression("PAIR")?)
        );
        for name in ["PAIR", "SET", "ENABLED", "CALCULATED"] {
            let local = checker
                .registry_structural_value(&expression(name)?)
                .err()
                .ok_or("expected local refusal")?;
            let imported = consumer
                .registry_structural_value(&expression(name)?)
                .err()
                .ok_or("expected imported refusal")?;
            assert_eq!(imported, local);
            assert!(imported.contains(name) && imported.contains("parts"));
        }
    }
    Ok(())
}

/// Previous schemas and crossed constant directories are misses. The existing row budget is enforced by the producer's
/// declaration check, with its constant and module named, without truncating or publishing the payload.
#[test]
fn constant_rows_refuse_old_schemas_crossed_facts_and_oversized_values() -> TestResult {
    let source = program(PROVIDER)?;
    let checker = checked(&source)?;
    let mut rows = CheckedNamespaceInterface::from_checked("parts", &["parts".into()], &source, &checker)?
        .ok_or("expected namespace")?;
    rows.schema = CheckedNamespaceInterface::SCHEMA - 1;
    assert!(rows.installable().is_err());
    rows.schema = CheckedNamespaceInterface::SCHEMA;
    rows.const_refusals.insert("NUMBER".into(), "crossed result".into());
    assert!(rows.installable().is_err());
    let limit = usize::try_from(internal_models_native::MAX_CHECKER_ROW_BYTES)?;
    let mut producer = checked(&program("pub const HUGE: str = \"x\"\n")?)?;
    producer.type_info.consts.structural_values.clear();
    let mut huge = program("pub const HUGE: str = \"x\"\n")?;
    let Declaration::Const(konst) = &mut huge.declarations.first_mut().ok_or("missing const")?.node else {
        return Err("expected const declaration".into());
    };
    konst.value.node = Expr::Literal(crate::ast::Literal::String("x".repeat(limit + 1)));
    producer.retain_structural_const(konst);
    let diagnostic = producer.errors.last().ok_or("expected producer size refusal")?;
    assert!(
        diagnostic.message.contains("HUGE")
            && diagnostic.message.contains("parts")
            && diagnostic.message.contains("budget")
    );
    assert!(
        producer
            .type_info
            .consts
            .structural_values
            .get("HUGE")
            .ok_or("missing size refusal")?
            .is_err()
    );
    Ok(())
}
