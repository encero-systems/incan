//! A Rust method called on a collection that stores Callables is instantiated at the collection's own element storage.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker};
use incan_lang::interop::{
    RustFunctionSig, RustItemKind, RustItemMetadata, RustMethodSig, RustParam, RustTypeInfo, RustVisibility,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// One `HashMap` method taking `receiver` and returning `result`, generic over the impl's three parameters.
fn map_method(name: &str, receiver: &str, result: &str) -> RustMethodSig {
    RustMethodSig {
        name: name.into(),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: vec![RustParam {
                name: Some("self".into()),
                type_display: receiver.into(),
            }],
            return_type: result.into(),
            is_async: false,
            is_unsafe: false,
        },
        impl_type_params: vec!["K".into(), "V".into(), "S".into()],
        impl_self_type: Some("std::collections::HashMap<K, V, S>".into()),
    }
}

/// `std::collections::HashMap<K, V, S>` with a defaulted hasher parameter, as Rust declares it, and its
/// `len(&self)`, `clear(&mut self)`, a `peek(&self) -> &V` lending a stored value, as `OccupiedEntry.get` does, and
/// two results that hold the value type: `slot(&self) -> Option<V>` and `holder(&self) -> Holder<K, V>`, a native
/// generic owner as `entry` returns one.
fn map_facts() -> BTreeMap<String, RustItemMetadata> {
    BTreeMap::from([
        (
            "std::collections::HashMap".to_owned(),
            RustItemMetadata {
                canonical_path: "std::collections::HashMap".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo {
                    type_params: vec!["K".into(), "V".into(), "S".into()],
                    type_param_defaults: vec![None, None, Some("i64".into())],
                    methods: vec![
                        map_method("len", "&Self", "usize"),
                        map_method("clear", "&mut Self", "()"),
                        map_method("peek", "&Self", "&V"),
                        map_method("slot", "&Self", "std::option::Option<V>"),
                        map_method("holder", "&Self", "std::collections::hash_map::Holder<K, V>"),
                    ],
                    ..RustTypeInfo::default()
                }),
            },
        ),
        (
            "std::collections::hash_map::Holder".to_owned(),
            RustItemMetadata {
                canonical_path: "std::collections::hash_map::Holder".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Type(RustTypeInfo {
                    type_params: vec!["K".into(), "V".into()],
                    type_param_defaults: vec![None, None],
                    ..RustTypeInfo::default()
                }),
            },
        ),
    ])
}

/// Map values that store a Callable: an Option of one, and a plain one.
const OPTIONAL: &str = r#"from rust::std::collections import HashMap


def seven() -> int:
    return 7


def count() -> int:
    mut table: dict[str, Option[Callable[() -> int]]] = {}
    table["a"] = Some(seven)
    return int(HashMap.len(table))
"#;

/// A map of optional Callables cleared through a `mut` borrow.
const CLEARED: &str = r#"from rust::std::collections import HashMap


def seven() -> int:
    return 7


def count() -> int:
    mut table: dict[str, Option[Callable[() -> int]]] = {}
    table["a"] = Some(seven)
    HashMap.clear(table)
    return int(HashMap.len(table))
"#;

const PLAIN: &str = r#"from rust::std::collections import HashMap


def seven() -> int:
    return 7


def count() -> int:
    mut table: dict[str, Callable[() -> int]] = {}
    table["a"] = seven
    return int(HashMap.len(table))
"#;

/// Check `source` against the map facts and build its Body IR module.
fn map_module(source: &str) -> Result<super::bir::BodyIrModule, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
    let mut loaves = Arc::try_unwrap(prelude).map_err(|_| "shared callable prelude")?;
    loaves.add_rust_facts(&Default::default(), map_facts());
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    Ok(crate::body_ir::build_body_ir_module(&program, &[], &facts, &context))
}

/// Check and lower `source` against the map facts, and return its plan with the type arguments of its
/// `HashMap.<method>(table)` call as the plan spells them.
fn map_call(source: &str, method: &str) -> Result<(incan_lowering::Plan, String), Box<dyn std::error::Error>> {
    let module = map_module(source)?;
    let plan = super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))?;
    let count = plan
        .functions
        .iter()
        .find(|function| function.name == "count")
        .ok_or("missing planned function count")?;
    let rendered = format!("{:?}", count.blocks);
    let callee = format!("Instantiated(\"std::collections::HashMap::{method}\", ");
    let call = rendered
        .split(callee.as_str())
        .nth(1)
        .ok_or_else(|| format!("missing HashMap::{method} call"))?;
    let arguments = call.split(']').next().unwrap_or_default().to_owned();
    Ok((plan, arguments))
}

/// The map stores `Option[Callable]` as an Option of an owned Callable, and `HashMap.len(table)` is instantiated at
/// that same carrier. A function pointer read back from the parameter's Rust spelling gave the call a second Option
/// layout, which planning refused against the map's own.
#[test]
fn a_rust_method_on_a_map_of_optional_callables_takes_the_maps_carrier() -> Result<(), Box<dyn std::error::Error>> {
    let (plan, arguments) = map_call(OPTIONAL, "len")?;
    assert_eq!(
        carrier_source(&plan, &arguments)?,
        "Option[<owned-callable>[() -> int]]"
    );
    Ok(())
}

/// A call that borrows the map mutably, `HashMap.clear(table)`, is instantiated at the map's own carrier too. Its
/// borrow's native target was read from the parameter's Rust spelling, where the stored Callable is a function
/// pointer, so the call took a second Option layout of the map's own type and planning refused the borrowed argument.
#[test]
fn a_rust_method_borrowing_a_map_of_optional_callables_mutably_takes_the_maps_carrier()
-> Result<(), Box<dyn std::error::Error>> {
    let (plan, arguments) = map_call(CLEARED, "clear")?;
    assert_eq!(
        carrier_source(&plan, &arguments)?,
        "Option[<owned-callable>[() -> int]]"
    );
    Ok(())
}

/// The source type of the carrier named first among a call's planned type `arguments`.
fn carrier_source(plan: &incan_lowering::Plan, arguments: &str) -> Result<String, Box<dyn std::error::Error>> {
    let carrier = arguments
        .split('"')
        .nth(1)
        .ok_or_else(|| format!("no carrier among the call's type arguments {arguments}"))?;
    let stored = plan
        .enums
        .iter()
        .find(|declaration| declaration.name == carrier)
        .ok_or_else(|| format!("missing carrier {carrier}"))?;
    Ok(stored.source_type.clone())
}

/// A map of plain Callables stores owned Callables, and the call is instantiated at them, not at function pointers.
#[test]
fn a_rust_method_on_a_map_of_callables_takes_the_maps_value_storage() -> Result<(), Box<dyn std::error::Error>> {
    let (_, arguments) = map_call(PLAIN, "len")?;
    assert!(arguments.contains("Closure"), "{arguments}");
    assert!(!arguments.contains("FunctionPointer"), "{arguments}");
    Ok(())
}

/// Clearing a map of plain Callables through a `mut` borrow is instantiated at its owned Callables as well.
#[test]
fn a_rust_method_borrowing_a_map_of_callables_mutably_takes_the_maps_value_storage()
-> Result<(), Box<dyn std::error::Error>> {
    let source = CLEARED
        .replace("Option[Callable[() -> int]]", "Callable[() -> int]")
        .replace("Some(seven)", "seven");
    let (_, arguments) = map_call(&source, "clear")?;
    assert!(arguments.contains("Closure"), "{arguments}");
    assert!(!arguments.contains("FunctionPointer"), "{arguments}");
    Ok(())
}

/// A map of plain Callables whose stored Callable a Rust method lends, then `tail` uses it.
fn lending(tail: &str) -> String {
    format!(
        "from rust::std::collections import HashMap\n\n\ndef seven() -> int:\n    return 7\n\n\ndef count() -> int:\n    mut table: dict[str, Callable[() -> int]] = {{}}\n    table[\"a\"] = seven\n{tail}"
    )
}

/// The rendered planned body of `count` in `plan`.
fn count_body(plan: &incan_lowering::Plan) -> Result<String, Box<dyn std::error::Error>> {
    let count = plan
        .functions
        .iter()
        .find(|function| function.name == "count")
        .ok_or("missing planned function count")?;
    Ok(format!("{:?}", count.blocks))
}

/// A Callable a Rust method's result lends is called through the loan, as a borrowed local is (RFC 164). The call's
/// callee had a checked `Borrowed[() -> int]` type whose signature Body IR did not read through the loan.
#[test]
fn a_callable_a_rust_method_lends_is_called_through_the_loan() -> Result<(), Box<dyn std::error::Error>> {
    let (plan, _) = map_call(&lending("    return HashMap.peek(table)()\n"), "peek")?;
    assert!(!count_body(&plan)?.contains("CloneClosure"));
    Ok(())
}

/// Binding a lent Callable to an owned `Callable` takes a clone of its environment, as the checker admits for a
/// Callable that keeps its state when called. Lowering had no conversion from the loan to an owned Closure.
#[test]
fn a_callable_a_rust_method_lends_is_cloned_into_an_owned_binding() -> Result<(), Box<dyn std::error::Error>> {
    let tail = "    factory: Callable[() -> int] = HashMap.peek(table)\n    return factory()\n";
    let (plan, _) = map_call(&lending(tail), "peek")?;
    assert!(count_body(&plan)?.contains("CloneClosure"));
    Ok(())
}

/// A Rust method whose result holds the map's value type, an `Option` of it or a native generic owner of it as
/// `HashMap.entry` returns one, gives its result the map's own Callable storage. The result was read back from the
/// specialized Rust display, which spells a stored Callable as a function pointer, so a local bound to it, or a
/// pattern over it, named a second layout of the call's own result.
#[test]
fn a_rust_result_holding_stored_callables_keeps_their_storage() -> Result<(), Box<dyn std::error::Error>> {
    for method in ["slot", "holder"] {
        let source = OPTIONAL.replace(
            "    return int(HashMap.len(table))\n",
            &format!("    kept = HashMap.{method}(table)\n    return int(HashMap.len(table))\n"),
        );
        let module = map_module(&source)?;
        let count = module
            .bodies
            .iter()
            .find(|body| body.name == "count")
            .ok_or("missing count")?;
        let kept = count
            .locals
            .iter()
            .find(|local| local.name.as_deref() == Some("kept"))
            .ok_or("missing kept")?;
        let rendered = format!("{:?}", kept.ty);
        assert!(
            rendered.contains(incan_semantics_core::OWNED_CALLABLE_STORAGE),
            "{method}: {rendered}"
        );
        // The test's `Holder` declares no native layout, so only the `Option` result is lowered as well.
        if method == "slot" {
            let (_, arguments) = map_call(&source, method)?;
            assert!(!arguments.is_empty(), "{method}");
        }
    }
    Ok(())
}
